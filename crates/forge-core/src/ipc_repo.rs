use serde::{Deserialize, Serialize};

use crate::hydra::HeadId;
use crate::{ProjectId, SessionId, UnixMs};

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RepoAt {
    #[default]
    Checkout,
    Head(HeadId),
}

impl RepoAt {
    pub fn is_checkout(&self) -> bool {
        matches!(self, RepoAt::Checkout)
    }
}

fn is_false(value: &bool) -> bool {
    !*value
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DiffSide {
    Unstaged,
    Staged,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum StatusState {
    Unmodified,
    Added,
    Modified,
    Deleted,
    Renamed,
    Copied,
    Untracked,
    Conflicted,
}

/// One path in `git status --porcelain=v2`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct StatusEntry {
    pub path: String,
    pub index: StatusState,
    pub worktree: StatusState,
    pub orig_path: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RepoStatus {
    /// Current branch, or `None` when HEAD is detached.
    pub branch: Option<String>,
    pub head: Option<String>,
    pub ahead: u32,
    pub behind: u32,
    pub entries: Vec<StatusEntry>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub fetched_ms: Option<UnixMs>,
    #[serde(default, skip_serializing_if = "is_false")]
    pub has_remote: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LogEntry {
    pub oid: String,
    pub parents: Vec<String>,
    pub author: String,
    pub when_ms: UnixMs,
    pub subject: String,
    pub refs: Vec<String>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct CommitLog {
    pub entries: Vec<LogEntry>,
    pub truncated: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct HunkRef {
    pub path: String,
    pub side: DiffSide,
    /// Hash of the hunk header and body bytes, hex encoded.
    pub hash: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Hunk {
    /// Zero-based hunk index inside the file diff.
    pub index: u32,
    pub header: String,
    pub hash: String,
    pub lines: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FileDiff {
    pub path: String,
    pub side: DiffSide,
    pub hunks: Vec<Hunk>,
    pub binary: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum StageOp {
    StageFile { path: String },
    UnstageFile { path: String },
    StageHunk { hunk: HunkRef },
    UnstageHunk { hunk: HunkRef },
    DiscardFile { path: String },
    DiscardHunk { hunk: HunkRef },
}

/// The git object a file blob is read from. Keeping this as a closed domain type prevents
/// the UI from asking git for arbitrary object syntax.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "reference", rename_all = "snake_case")]
pub enum RepoBlobRef {
    Head,
    Checkpoint { session: SessionId, checkpoint: u32 },
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "repo_op", rename_all = "snake_case")]
pub enum RepoRequest {
    Blob {
        project: ProjectId,
        reference: RepoBlobRef,
        path: String,
    },
    Status {
        project: ProjectId,
        #[serde(default, skip_serializing_if = "RepoAt::is_checkout")]
        at: RepoAt,
    },
    Diff {
        project: ProjectId,
        path: String,
        side: DiffSide,
        #[serde(default, skip_serializing_if = "RepoAt::is_checkout")]
        at: RepoAt,
    },
    Stage {
        project: ProjectId,
        mutation: StageOp,
    },
    Commit {
        project: ProjectId,
        message: String,
    },
    Branches {
        project: ProjectId,
    },
    CreateBranch {
        project: ProjectId,
        name: String,
    },
    /// Switch branches, refused with a dirty tree.
    SwitchBranch {
        project: ProjectId,
        name: String,
    },
    Fetch {
        project: ProjectId,
    },
    Pull {
        project: ProjectId,
    },
    Push {
        project: ProjectId,
    },
    Log {
        project: ProjectId,
        limit: u32,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        branch: Option<String>,
    },
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BranchList {
    pub current: Option<String>,
    pub branches: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ChangeOutcome {
    /// Whether the operation applied changes. A repeated completed operation is a no-op.
    pub changed: bool,
    /// Hidden safety ref taken before a discard.
    pub safety_ref: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum RepoOutcome {
    Blob {
        reference: RepoBlobRef,
        path: String,
        /// Raw blob bytes. Text decoding is a UI/editor concern.
        data: Vec<u8>,
    },
    Status(RepoStatus),
    Diff(FileDiff),
    Changed(ChangeOutcome),
    Committed {
        oid: String,
    },
    Branches(BranchList),
    BranchCreated,
    BranchSwitched,
    Fetched {
        at_ms: UnixMs,
    },
    Pulled {
        changed: bool,
        behind_left: u32,
    },
    Pushed {
        commits: u32,
    },
    Log(CommitLog),
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, thiserror::Error)]
#[serde(rename_all = "snake_case")]
pub enum RepoError {
    #[error("the diff changed; refresh and retry")]
    Stale,
    #[error("the git index is locked by another process")]
    IndexLocked,
    #[error("an agent is writing in this project")]
    BusyProject,
    #[error("this folder is not a git repository")]
    NotARepo,
    #[error("{0}")]
    Refused(String),
    #[error(
        "the remote could not be reached or refused us: {0}. Ask the user to sign in to git in their own shell"
    )]
    Network(String),
    #[error(
        "the branch has diverged from its upstream; read `repo.log` and `repo.status`, then merge or rebase in your own shell"
    )]
    Diverged,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RepoReply {
    pub result: Result<RepoOutcome, RepoError>,
}
