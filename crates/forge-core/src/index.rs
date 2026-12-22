//! Code-index domain types. These types are pure data and validation; backends and IO live in
//! `forge-index`.

use std::path::{Path, PathBuf};

use serde::{Deserialize, Deserializer, Serialize, Serializer};

use crate::{ProjectId, SessionId};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum IndexKind {
    /// No backend is installed or enabled.
    None,
    CodeGraph,
    Index3d,
}

/// A validated repository root: absolute, canonical and an existing directory.
#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize)]
#[serde(transparent)]
pub struct RepoRoot(PathBuf);

impl RepoRoot {
    pub fn new(path: impl Into<PathBuf>) -> Result<Self, InvalidIndexInput> {
        let path = path.into();
        if !path.is_absolute() {
            return Err(InvalidIndexInput::new("repository root must be absolute"));
        }
        if !path.is_dir() {
            return Err(InvalidIndexInput::new(
                "repository root must be an existing directory",
            ));
        }
        let canonical = path.canonicalize().map_err(|err| {
            InvalidIndexInput::new(format!("repository root cannot be canonicalized: {err}"))
        })?;
        Ok(RepoRoot(canonical))
    }

    pub fn path(&self) -> &Path {
        &self.0
    }
}

impl<'de> Deserialize<'de> for RepoRoot {
    fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
    where
        D: Deserializer<'de>,
    {
        let path = PathBuf::deserialize(deserializer)?;
        Self::new(path).map_err(serde::de::Error::custom)
    }
}

/// Derived state of one project's index. It is never persisted as truth.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "phase", rename_all = "snake_case")]
pub enum IndexPhase {
    NotInstalled,
    Off,
    Queued,
    Building {
        pct: Option<u8>,
        #[serde(default)]
        files: Option<(u32, u32)>,
    },
    Ready {
        files: u32,
        symbols: u32,
        synced_ms: i64,
    },
    Syncing {
        files: u32,
    },
    /// Files changed after the last successful sync.
    Stale {
        since_ms: i64,
    },
    /// The last build or sync failed. Sticky until refresh or a changed fingerprint.
    Failed {
        message: String,
    },
}

/// Daemon-wide index status for the status chip.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct IndexView {
    pub backend: IndexKind,
    pub version: Option<String>,
    pub auto: bool,
    #[serde(default)]
    pub codegraph_installed: bool,
    pub projects: Vec<(ProjectId, IndexPhase)>,
    #[serde(default)]
    pub backends: Vec<(ProjectId, IndexKind)>,
    #[serde(default)]
    pub details: Vec<(ProjectId, String)>,
}

/// A validated explore query: non-empty, at most 2000 bytes, with no NUL.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize)]
#[serde(transparent)]
pub struct ExploreQuery(String);

impl ExploreQuery {
    pub const MAX_LEN: usize = 2_000;

    pub fn new(text: impl Into<String>) -> Result<Self, InvalidIndexInput> {
        let text = text.into();
        if text.is_empty() {
            return Err(InvalidIndexInput::new("explore query must not be empty"));
        }
        if text.len() > Self::MAX_LEN {
            return Err(InvalidIndexInput::new("explore query is over 2000 bytes"));
        }
        if text.contains('\0') {
            return Err(InvalidIndexInput::new("explore query must not contain NUL"));
        }
        Ok(ExploreQuery(text))
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }

    pub fn into_string(self) -> String {
        self.0
    }
}

impl TryFrom<String> for ExploreQuery {
    type Error = InvalidIndexInput;

    fn try_from(value: String) -> Result<Self, Self::Error> {
        Self::new(value)
    }
}

impl TryFrom<&str> for ExploreQuery {
    type Error = InvalidIndexInput;

    fn try_from(value: &str) -> Result<Self, Self::Error> {
        Self::new(value)
    }
}

impl<'de> Deserialize<'de> for ExploreQuery {
    fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
    where
        D: Deserializer<'de>,
    {
        let text = String::deserialize(deserializer)?;
        Self::new(text).map_err(serde::de::Error::custom)
    }
}

/// Largest explore answer passed across IPC.
pub const EXPLORE_TEXT_CAP_BYTES: usize = 64 * 1024;
const TRUNCATED_NOTICE: &str = "\n… index answer truncated to 64 KiB\n";

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Explored {
    /// Answer text, capped at [`EXPLORE_TEXT_CAP_BYTES`].
    pub text: String,
    /// Whether the answer may omit very recent edits.
    pub stale: bool,
}

impl Explored {
    /// Build an answer, truncating oversize backend output at the wire cap.
    pub fn new(text: impl Into<String>, stale: bool) -> Self {
        let mut text = text.into();
        if text.len() > EXPLORE_TEXT_CAP_BYTES {
            let body_cap = EXPLORE_TEXT_CAP_BYTES.saturating_sub(TRUNCATED_NOTICE.len());
            let mut cut = body_cap;
            while cut > 0 && !text.is_char_boundary(cut) {
                cut -= 1;
            }
            text.truncate(cut);
            text.push_str(TRUNCATED_NOTICE);
        }
        Explored { text, stale }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ExploreTool {
    pub name: String,
    pub description: String,
}

impl ExploreTool {
    /// The CodeGraph explore tool metadata shared by the backend and Forge's MCP server.
    pub fn codegraph() -> Self {
        ExploreTool {
            name: "codegraph_explore".into(),
            description: "Explore the repository's CodeGraph index with a natural-language code question. Answers reflect the project root index and may omit a head's uncommitted worktree edits.".into(),
        }
    }
}

impl IndexKind {
    pub const DEFAULT: IndexKind = IndexKind::Index3d;

    pub fn from_setting(value: Option<&str>) -> Self {
        match value {
            Some("none") => IndexKind::None,
            Some("codegraph") => IndexKind::CodeGraph,
            _ => IndexKind::DEFAULT,
        }
    }

    pub fn tool_name(self) -> &'static str {
        match self {
            IndexKind::CodeGraph => "codegraph_explore",
            IndexKind::None | IndexKind::Index3d => "index_explore",
        }
    }

    pub fn explore_tool(self) -> Option<ExploreTool> {
        match self {
            IndexKind::None => None,
            IndexKind::CodeGraph => Some(ExploreTool::codegraph()),
            IndexKind::Index3d => Some(ExploreTool::index3d()),
        }
    }
}

impl ExploreTool {
    pub fn index3d() -> Self {
        ExploreTool {
            name: "index_explore".into(),
            description: "Use this first, before Grep or Read, for any question about this repository's code: where something is, how it works, or which places a change must touch. One call searches the whole project index and returns the most relevant symbols and files, ranked, each with its exact `path:start-end` line range. The best matches come with their verbatim source, so treat shown source as already read and do not re-open it; the others come as signatures you can Read by line range. The query can be a natural-language question or the symbol and file names you already know; include identifiers when you have them. Call it again with a new query when you move to a different area. Answers reflect the project root index and may omit a head's uncommitted worktree edits.".into(),
        }
    }
}

/// What an install would download and where it would put it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct InstallPlan {
    pub version: String,
    pub url: String,
    /// Exact archive size in bytes.
    pub size: u64,
    /// User-chosen install parent folder.
    pub dest: PathBuf,
    /// Expected lowercase hex SHA-256 of the archive.
    pub sha256: String,
}

#[derive(
    Debug, Clone, Copy, Default, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize,
)]
#[serde(rename_all = "snake_case")]
pub enum Lod {
    L0,
    L1,
    L2,
    #[default]
    L3,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Intent {
    Question,
    Fix,
    Feature,
    Refactor,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct SessionKey {
    pub session: SessionId,
    pub epoch: u32,
}

pub const NOT_FOUND_PREFIX: &str = "not found: ";

pub const VIEW_FOCUS_MAX: usize = 16;
pub const VIEW_FOCUS_ITEM_MAX: usize = 300;
pub const EXPAND_NODE_MAX: usize = 512;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(try_from = "ViewParamsRaw")]
pub struct ViewParams {
    pub query: ExploreQuery,
    pub focus: Vec<String>,
    pub intent: Option<Intent>,
    pub cursor: Option<u32>,
}

#[derive(Deserialize)]
struct ViewParamsRaw {
    query: ExploreQuery,
    #[serde(default)]
    focus: Vec<String>,
    #[serde(default)]
    intent: Option<Intent>,
    #[serde(default)]
    cursor: Option<u32>,
}

impl ViewParams {
    pub fn new(
        query: ExploreQuery,
        focus: Vec<String>,
        intent: Option<Intent>,
        cursor: Option<u32>,
    ) -> Result<Self, InvalidIndexInput> {
        if focus.len() > VIEW_FOCUS_MAX {
            return Err(InvalidIndexInput::new("focus has more than 16 entries"));
        }
        if focus
            .iter()
            .any(|item| item.is_empty() || item.len() > VIEW_FOCUS_ITEM_MAX || item.contains('\0'))
        {
            return Err(InvalidIndexInput::new(
                "each focus entry must be 1 to 300 bytes with no NUL",
            ));
        }
        Ok(ViewParams {
            query,
            focus,
            intent,
            cursor,
        })
    }
}

impl TryFrom<ViewParamsRaw> for ViewParams {
    type Error = InvalidIndexInput;

    fn try_from(raw: ViewParamsRaw) -> Result<Self, Self::Error> {
        ViewParams::new(raw.query, raw.focus, raw.intent, raw.cursor)
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(try_from = "ExpandParamsRaw")]
pub struct ExpandParams {
    pub node: String,
    pub lod: Lod,
    pub cursor: Option<u32>,
}

#[derive(Deserialize)]
struct ExpandParamsRaw {
    node: String,
    #[serde(default)]
    lod: Lod,
    #[serde(default)]
    cursor: Option<u32>,
}

impl ExpandParams {
    pub fn new(
        node: impl Into<String>,
        lod: Lod,
        cursor: Option<u32>,
    ) -> Result<Self, InvalidIndexInput> {
        let node = node.into();
        if node.is_empty() || node.len() > EXPAND_NODE_MAX || node.contains('\0') {
            return Err(InvalidIndexInput::new(
                "node must be 1 to 512 bytes with no NUL",
            ));
        }
        Ok(ExpandParams { node, lod, cursor })
    }
}

impl TryFrom<ExpandParamsRaw> for ExpandParams {
    type Error = InvalidIndexInput;

    fn try_from(raw: ExpandParamsRaw) -> Result<Self, Self::Error> {
        ExpandParams::new(raw.node, raw.lod, raw.cursor)
    }
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ViewStats {
    pub nodes: u32,
    pub l3: u16,
    pub l2: u16,
    pub l1: u16,
    pub l0: u16,
    pub seen: u16,
    pub bytes: u32,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ViewText {
    pub text: String,
    pub stale: bool,
    pub stats: ViewStats,
    pub more: Option<u32>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BenchRow {
    pub date: String,
    pub name: String,
    pub synthetic: bool,
    pub engine: String,
    pub model: Option<String>,
    pub runs: u8,
    pub tasks: u16,
    pub verdict: Option<String>,
    pub headline: String,
    pub path: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SymbolHit {
    pub name: String,
    pub kind: String,
    pub path: String,
    pub line: u32,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct SymbolPage {
    pub hits: Vec<SymbolHit>,
    pub total: u32,
    pub more: Option<u32>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "index_op", rename_all = "snake_case")]
pub enum IndexCall {
    Status,
    InstallPlan {
        dest: PathBuf,
    },
    Install {
        dest: PathBuf,
        /// Version the user was shown; must match the pin.
        version: String,
        /// Whether the user explicitly confirmed a system-drive destination.
        c_confirmed: bool,
    },
    /// Refresh one project. `full` rebuilds instead of incremental sync.
    Refresh {
        project: ProjectId,
        full: bool,
    },
    SetAuto {
        auto: bool,
    },
    /// Explore the project index. The project is supplied by the caller's capability, not here.
    Explore {
        query: ExploreQuery,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        project: Option<ProjectId>,
    },
    View {
        project: ProjectId,
        session: Option<SessionId>,
        params: ViewParams,
    },
    Expand {
        project: ProjectId,
        session: Option<SessionId>,
        params: ExpandParams,
    },
    BenchReports,
    Symbols {
        project: ProjectId,
        query: String,
        limit: u32,
        offset: u32,
    },
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "index_r", rename_all = "snake_case")]
pub enum IndexReply {
    View { view: IndexView },
    Plan { plan: InstallPlan },
    Installed { view: IndexView },
    Explored { explored: Explored },
    Viewed { view: ViewText },
    Bench { rows: Vec<BenchRow> },
    Symbols { symbols: SymbolPage },
    Ok,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, thiserror::Error)]
// Adjacent tagging: an internally tagged enum cannot carry `Refused(String)`.
#[serde(tag = "index_error", content = "detail", rename_all = "snake_case")]
pub enum IndexError {
    #[error("the code index is not installed")]
    NotInstalled,
    #[error("the index is being built")]
    Building,
    #[error("the index service is busy")]
    Busy,
    #[error("{0}")]
    Refused(String),
    #[error("index backend: {0}")]
    Backend(String),
    #[error("{path}: {message}")]
    Io { path: PathBuf, message: String },
}

impl IndexError {
    /// Build an IO variant without exposing OS error types in the domain enum.
    pub fn io(path: impl Into<PathBuf>, source: &std::io::Error) -> Self {
        IndexError::Io {
            path: path.into(),
            message: source.to_string(),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("{0}")]
pub struct InvalidIndexInput(String);

impl InvalidIndexInput {
    fn new(text: impl Into<String>) -> Self {
        InvalidIndexInput(text.into())
    }
}

impl Serialize for InvalidIndexInput {
    fn serialize<S>(&self, serializer: S) -> Result<S::Ok, S::Error>
    where
        S: Serializer,
    {
        serializer.serialize_str(&self.0)
    }
}
