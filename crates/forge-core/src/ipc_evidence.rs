use std::fmt;
use std::path::PathBuf;
use std::str::FromStr;

use serde::{Deserialize, Serialize};

use crate::browser::{DevicePreset, HttpUrl};
use crate::{ProjectId, SessionId, UnixMs};

pub const NOT_BUILT: &str = "evidence is not built yet in this Forge";

pub const NAME_MAX: usize = 80;
pub const NOTE_MAX: usize = 4_000;
pub const TITLE_MAX: usize = 120;
pub const WHAT_MAX: usize = 600;
pub const REASON_MAX: usize = 300;
pub const CITES_MAX: usize = 12;
pub const SUMMARY_MAX: usize = 400;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(transparent)]
pub struct InvestigationId(pub i64);

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(transparent)]
pub struct FindingId(pub i64);

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(transparent)]
pub struct RunId(pub i64);

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("`{value}` is not one of: {valid}")]
pub struct InvalidEvidenceValue {
    pub value: String,
    pub valid: &'static str,
}

macro_rules! text_enum {
    ($name:ident, $valid:literal, { $($variant:ident => $text:literal),+ $(,)? }) => {
        impl $name {
            pub const ALL: &'static [$name] = &[$($name::$variant),+];

            pub fn as_str(self) -> &'static str {
                match self {
                    $($name::$variant => $text),+
                }
            }
        }

        impl fmt::Display for $name {
            fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                f.write_str(self.as_str())
            }
        }

        impl FromStr for $name {
            type Err = InvalidEvidenceValue;

            fn from_str(text: &str) -> Result<Self, Self::Err> {
                match text {
                    $($text => Ok($name::$variant),)+
                    other => Err(InvalidEvidenceValue {
                        value: other.to_owned(),
                        valid: $valid,
                    }),
                }
            }
        }
    };
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TargetKind {
    Web,
    Electron,
    Binary,
    Android,
    Wasm,
    Folder,
}

text_enum!(TargetKind, "web, electron, binary, android, wasm, folder", {
    Web => "web",
    Electron => "electron",
    Binary => "binary",
    Android => "android",
    Wasm => "wasm",
    Folder => "folder",
});

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum FindingKind {
    Ui,
    Feature,
}

text_enum!(FindingKind, "ui, feature", {
    Ui => "ui",
    Feature => "feature",
});

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum FindingStatus {
    New,
    Planned,
    Built,
    Dismissed,
}

text_enum!(FindingStatus, "new, planned, built, dismissed", {
    New => "new",
    Planned => "planned",
    Built => "built",
    Dismissed => "dismissed",
});

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RunKind {
    Capture,
    Rea,
}

text_enum!(RunKind, "capture, rea", {
    Capture => "capture",
    Rea => "rea",
});

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RunState {
    Idle,
    Running,
    Finished,
    Failed,
    Cancelled,
}

text_enum!(RunState, "idle, running, finished, failed, cancelled", {
    Idle => "idle",
    Running => "running",
    Finished => "finished",
    Failed => "failed",
    Cancelled => "cancelled",
});

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CapturePart {
    Summary,
    A11y,
    Styles,
    Assets,
    Html,
    Result,
}

text_enum!(CapturePart, "summary, a11y, styles, assets, html, result", {
    Summary => "summary",
    A11y => "a11y",
    Styles => "styles",
    Assets => "assets",
    Html => "html",
    Result => "result",
});

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum InstallTool {
    Rea,
    Node,
}

text_enum!(InstallTool, "rea, node", {
    Rea => "rea",
    Node => "node",
});

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ReadyTool {
    Rea,
    Node,
    Ghidra,
    Jdk,
    Apktool,
    Jadx,
    Adb,
}

text_enum!(ReadyTool, "rea, node, ghidra, jdk, apktool, jadx, adb", {
    Rea => "rea",
    Node => "node",
    Ghidra => "ghidra",
    Jdk => "jdk",
    Apktool => "apktool",
    Jadx => "jadx",
    Adb => "adb",
});

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Ready {
    Found,
    Missing,
    Optional,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ItemRef {
    Capture(i64),
    Rea(i64),
    Note(i64),
}

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("`{0}` is not an evidence id like c-12, r-13 or note-4")]
pub struct InvalidItemRef(pub String);

impl fmt::Display for ItemRef {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            ItemRef::Capture(id) => write!(f, "c-{id}"),
            ItemRef::Rea(id) => write!(f, "r-{id}"),
            ItemRef::Note(id) => write!(f, "note-{id}"),
        }
    }
}

impl FromStr for ItemRef {
    type Err = InvalidItemRef;

    fn from_str(text: &str) -> Result<Self, Self::Err> {
        let bad = || InvalidItemRef(text.to_owned());
        let (make, digits): (fn(i64) -> ItemRef, &str) = if let Some(rest) = text.strip_prefix("c-")
        {
            (ItemRef::Capture, rest)
        } else if let Some(rest) = text.strip_prefix("r-") {
            (ItemRef::Rea, rest)
        } else if let Some(rest) = text.strip_prefix("note-") {
            (ItemRef::Note, rest)
        } else {
            return Err(bad());
        };
        if digits.is_empty() || digits.len() > 18 || !digits.bytes().all(|b| b.is_ascii_digit()) {
            return Err(bad());
        }
        let id: i64 = digits.parse().map_err(|_| bad())?;
        if id < 1 {
            return Err(bad());
        }
        Ok(make(id))
    }
}

impl Serialize for ItemRef {
    fn serialize<S>(&self, serializer: S) -> Result<S::Ok, S::Error>
    where
        S: serde::Serializer,
    {
        serializer.collect_str(self)
    }
}

impl<'de> Deserialize<'de> for ItemRef {
    fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
    where
        D: serde::Deserializer<'de>,
    {
        let text = String::deserialize(deserializer)?;
        text.parse().map_err(serde::de::Error::custom)
    }
}

pub fn cites_to_text(cites: &[ItemRef]) -> String {
    cites
        .iter()
        .map(ToString::to_string)
        .collect::<Vec<_>>()
        .join(",")
}

pub fn cites_from_text(text: &str) -> Result<Vec<ItemRef>, InvalidItemRef> {
    if text.is_empty() {
        return Ok(Vec::new());
    }
    text.split(',').map(str::parse).collect()
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum EvidenceBy {
    You,
    Session(SessionId),
}

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("`{0}` is not one of: you, session:<id>")]
pub struct InvalidEvidenceBy(pub String);

impl fmt::Display for EvidenceBy {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            EvidenceBy::You => f.write_str("you"),
            EvidenceBy::Session(id) => write!(f, "session:{}", id.0),
        }
    }
}

impl FromStr for EvidenceBy {
    type Err = InvalidEvidenceBy;

    fn from_str(text: &str) -> Result<Self, Self::Err> {
        match text {
            "you" => Ok(EvidenceBy::You),
            other => other
                .strip_prefix("session:")
                .and_then(|id| id.parse::<i64>().ok())
                .map(|id| EvidenceBy::Session(SessionId(id)))
                .ok_or_else(|| InvalidEvidenceBy(text.to_owned())),
        }
    }
}

impl Serialize for EvidenceBy {
    fn serialize<S>(&self, serializer: S) -> Result<S::Ok, S::Error>
    where
        S: serde::Serializer,
    {
        serializer.collect_str(self)
    }
}

impl<'de> Deserialize<'de> for EvidenceBy {
    fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
    where
        D: serde::Deserializer<'de>,
    {
        let text = String::deserialize(deserializer)?;
        text.parse().map_err(serde::de::Error::custom)
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "evidence_op", rename_all = "snake_case")]
pub enum EvidenceCall {
    List {
        project: ProjectId,
    },
    Show {
        project: ProjectId,
        investigation: InvestigationId,
    },
    Item {
        project: ProjectId,
        item: ItemRef,
        part: CapturePart,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        cursor: Option<u32>,
    },
    Findings {
        project: ProjectId,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        investigation: Option<InvestigationId>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        status: Option<FindingStatus>,
    },
    Readiness {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        project: Option<ProjectId>,
        #[serde(default)]
        fresh: bool,
    },
    Create {
        project: ProjectId,
        target: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        name: Option<String>,
    },
    CaptureRun {
        project: ProjectId,
        investigation: InvestigationId,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        url: Option<HttpUrl>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        device: Option<DevicePreset>,
    },
    ReaRun {
        project: ProjectId,
        investigation: InvestigationId,
        tool: String,
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        args: Vec<String>,
    },
    NoteAdd {
        project: ProjectId,
        investigation: InvestigationId,
        text: String,
    },
    FindingAdd {
        project: ProjectId,
        investigation: InvestigationId,
        kind: FindingKind,
        title: String,
        what: String,
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        cites: Vec<ItemRef>,
    },
    FindingStatus {
        project: ProjectId,
        finding: FindingId,
        status: FindingStatus,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        reason: Option<String>,
    },
    FindingExport {
        project: ProjectId,
        finding: FindingId,
    },
    BriefBuild {
        project: ProjectId,
        investigation: InvestigationId,
        findings: Vec<FindingId>,
        #[serde(default)]
        start: bool,
    },
    Delete {
        project: ProjectId,
        investigation: InvestigationId,
    },
    Install {
        tool: InstallTool,
        dest: PathBuf,
        #[serde(default)]
        c_confirmed: bool,
    },
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "evidence_r", content = "value", rename_all = "snake_case")]
pub enum EvidenceReply {
    Investigations(Vec<InvestigationRow>),
    Investigation(Box<InvestigationView>),
    Item(ItemPage),
    Findings(Vec<FindingRow>),
    Readiness(ReadinessView),
    Created(InvestigationRow),
    RunStarted {
        run: RunId,
        session: SessionId,
    },
    Noted {
        note: i64,
    },
    Filed(FindingRow),
    Moved {
        finding: FindingId,
        from: FindingStatus,
        to: FindingStatus,
    },
    Exported {
        path: String,
    },
    BriefBuilt {
        card: SessionId,
        chars: u32,
    },
    Deleted {
        investigation: InvestigationId,
        files: u64,
    },
    Installed {
        tool: InstallTool,
        version: String,
        path: PathBuf,
        bytes: u64,
    },
    InstallPlan {
        tool: InstallTool,
        version: String,
        url: String,
        size: u64,
        dest: PathBuf,
    },
    Refused(EvidenceRefusal),
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct InvestigationRow {
    pub id: InvestigationId,
    pub name: String,
    pub target: String,
    pub kind: TargetKind,
    pub kind_why: String,
    pub captures: u32,
    pub results: u32,
    pub notes: u32,
    pub findings: u32,
    pub state: RunState,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub session: Option<SessionId>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct InvestigationView {
    pub row: InvestigationRow,
    pub items: Vec<ItemRow>,
    pub notes: Vec<NoteRow>,
    pub findings: Vec<FindingRow>,
    pub runs: Vec<RunRow>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub measured: Option<StyleSummary>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ItemRow {
    pub item: ItemRef,
    pub run: RunId,
    pub summary: String,
    pub bytes: u64,
    pub at_ms: UnixMs,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ItemPage {
    pub item: ItemRef,
    pub part: CapturePart,
    pub text: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub more: Option<u32>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct NoteRow {
    pub id: i64,
    pub text: String,
    pub by: EvidenceBy,
    pub at_ms: UnixMs,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FindingRow {
    pub id: FindingId,
    pub investigation: InvestigationId,
    pub kind: FindingKind,
    pub title: String,
    pub what: String,
    pub status: FindingStatus,
    pub cites: Vec<ItemRef>,
    pub by: EvidenceBy,
    pub changed_ms: UnixMs,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RunRow {
    pub id: RunId,
    pub kind: RunKind,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tool: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub session: Option<SessionId>,
    pub state: RunState,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
    pub started_ms: UnixMs,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub finished_ms: Option<UnixMs>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct StyleSummary {
    pub colours: Vec<String>,
    pub fonts: Vec<String>,
    pub radius: Vec<String>,
    pub spacing: Vec<String>,
    pub from: ItemRef,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ReadinessView {
    pub rows: Vec<ReadyRow>,
    pub rea_pin: String,
    pub rea_tools: Vec<String>,
    pub checked_ms: UnixMs,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ReadyRow {
    pub tool: ReadyTool,
    pub state: Ready,
    pub note: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub path: Option<PathBuf>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "refusal", rename_all = "snake_case")]
pub enum EvidenceRefusal {
    NotFound {
        what: String,
        valid: Vec<String>,
    },
    BadTarget {
        why: String,
    },
    Outside {
        path: String,
    },
    WrongKind {
        kind: TargetKind,
        use_instead: String,
    },
    Busy {
        run: RunId,
    },
    NotReady {
        missing: Vec<ReadyTool>,
    },
    NoWindow,
    BrowserOff,
    BadMove {
        from: FindingStatus,
        valid: Vec<FindingStatus>,
    },
    Invalid {
        field: String,
        why: String,
    },
    Unavailable {
        reason: String,
    },
}

impl EvidenceRefusal {
    pub fn not_built() -> Self {
        EvidenceRefusal::Unavailable {
            reason: NOT_BUILT.into(),
        }
    }
}
