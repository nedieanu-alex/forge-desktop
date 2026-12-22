use std::path::PathBuf;

use serde::{Deserialize, Serialize};

use crate::UnixMs;
use crate::ipc_m8::CallRefusal;

pub const NOT_BUILT: &str = "not built yet";

pub const DOCTOR_REPORT_VERSION: u8 = 2;

pub const NO_DETAILS_LINE: &str = "Forge closed unexpectedly · no details were captured";

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "health_op", rename_all = "snake_case")]
pub enum HealthCall {
    Doctor,
    CrashReports {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        name: Option<String>,
    },
    Updates,
    UpdateCheck,
    CrashSummary,
    AckCrash {
        name: String,
    },
    MoveCheck {
        to: String,
    },
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MoveBlocker {
    pub what: String,
    pub next: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "health_r", content = "value", rename_all = "snake_case")]
pub enum HealthReply {
    Doctor(Box<DoctorReport>),
    Crashes(Vec<CrashRow>),
    CrashSummary(CrashSummary),
    Crash { name: String, text: String },
    NoSuchCrash { name: String, valid: Vec<String> },
    Updates(UpdateStatus),
    MoveBlockers(Vec<MoveBlocker>),
    Refused(CallRefusal),
    Unavailable { reason: String },
}

impl HealthReply {
    pub fn not_built() -> Self {
        HealthReply::Unavailable {
            reason: NOT_BUILT.to_owned(),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct UpdateStatus {
    pub switch_on: bool,
    pub current: String,
    pub install_dir: PathBuf,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_check_ms: Option<UnixMs>,
    pub result: CheckResult,
    pub checking: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "state", rename_all = "snake_case")]
pub enum CheckResult {
    Never,
    UpToDate {
        latest: String,
    },
    Available {
        version: String,
        name: String,
        notes: String,
        page: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        published_ms: Option<UnixMs>,
    },
    NoPublicRelease,
    Limited {
        until_ms: UnixMs,
    },
    Failed {
        why: String,
    },
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CrashRow {
    pub name: String,
    pub at_ms: UnixMs,
    pub process: String,
    pub first_line: String,
    pub bytes: u64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DoctorReport {
    pub report: u8,
    pub forge: ForgeSection,
    pub paths: PathsSection,
    pub ipc: IpcSection,
    pub store: StoreSection,
    pub engines: Option<Vec<EngineCheck>>,
    pub vault: VaultCheck,
    pub tools: Vec<ToolCheck>,
    pub web: WebCheck,
    pub remote: Option<RemoteCheck>,
    pub updates: UpdateStatus,
    pub crashes: CrashSummary,
    pub problems: Vec<Problem>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ForgeSection {
    pub version: String,
    pub build: Option<String>,
    pub protocol: u32,
    pub schema: u32,
    pub os: String,
    pub arch: String,
    pub dev_ui_drive: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PathsSection {
    pub data_dir: String,
    pub source: String,
    pub exe_dir: String,
    pub pointer_file: String,
    pub on_system_drive: bool,
    pub db: String,
    pub install_dir: String,
    pub installed: bool,
    pub free_data_bytes: Option<u64>,
    pub free_install_bytes: Option<u64>,
    pub data_bytes: u64,
    pub logs_bytes: u64,
    pub tmp_bytes: u64,
    pub walk_capped: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct IpcSection {
    pub endpoint: String,
    pub state: String,
    pub pid: Option<u32>,
    pub clients: Option<u32>,
    pub detail: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct StoreSection {
    pub exists: bool,
    pub schema_version: u32,
    pub supported: u32,
    pub journal_mode: String,
    pub quick_check_ok: bool,
    pub error: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum EngineState {
    Ready,
    NotSignedIn,
    NotInstalled,
    Failed,
    Unknown,
}

impl EngineState {
    pub fn as_str(self) -> &'static str {
        match self {
            EngineState::Ready => "ready",
            EngineState::NotSignedIn => "not signed in",
            EngineState::NotInstalled => "not installed",
            EngineState::Failed => "failed",
            EngineState::Unknown => "unknown",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct EngineCheck {
    pub kind: String,
    pub command: String,
    pub installed: bool,
    pub version: Option<String>,
    pub state: EngineState,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum VaultState {
    Absent,
    Opens,
    Unreadable,
}

impl VaultState {
    pub fn as_str(self) -> &'static str {
        match self {
            VaultState::Absent => "absent",
            VaultState::Opens => "opens",
            VaultState::Unreadable => "unreadable",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct VaultCheck {
    pub state: VaultState,
    pub entries: u32,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ToolCheck {
    pub name: String,
    pub installed: Option<String>,
    pub pinned: Option<String>,
    pub sha_pinned: bool,
    pub path: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct WebCheck {
    pub webview: Option<String>,
    pub chrome: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RemoteCheck {
    pub mode: String,
    pub listening: bool,
    pub phones: u8,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CrashSummary {
    pub count: u32,
    pub newest: Option<CrashRow>,
    pub closed_unexpectedly: bool,
    #[serde(default)]
    pub unseen: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Problem {
    pub section: String,
    pub text: String,
    pub next: String,
}
