use std::fmt;
use std::path::PathBuf;

use serde::{Deserialize, Serialize};

use crate::agent::TurnId;
use crate::surface::SurfaceError;
use crate::{SessionId, UnixMs};

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PcSeen {
    pub pid: u32,
    pub started: u64,
    pub exe: PathBuf,
    #[serde(default)]
    pub judged: String,
    /// The card was made for a program in a folder the user can write to.
    #[serde(default)]
    pub loose: bool,
    pub turn: TurnId,
}

impl PcSeen {
    pub fn print(&self) -> String {
        let mut print = format!("{}:{}:{}", self.pid, self.started, self.exe.display());
        if !self.judged.is_empty() {
            print.push(':');
            print.push_str(&self.judged);
        }
        print
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PcVerb {
    Press,
    SetText,
    Toggle,
    Select,
    Open,
    Close,
}

impl PcVerb {
    pub const ALL: [PcVerb; 6] = [
        PcVerb::Press,
        PcVerb::SetText,
        PcVerb::Toggle,
        PcVerb::Select,
        PcVerb::Open,
        PcVerb::Close,
    ];

    pub fn as_str(self) -> &'static str {
        match self {
            PcVerb::Press => "press",
            PcVerb::SetText => "set_text",
            PcVerb::Toggle => "toggle",
            PcVerb::Select => "select",
            PcVerb::Open => "open",
            PcVerb::Close => "close",
        }
    }
}

#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PcAct {
    pub verb: PcVerb,
    pub at: u32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub text: Option<String>,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub replace: bool,
}

impl fmt::Debug for PcAct {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{} e{}", self.verb.as_str(), self.at)?;
        if let Some(text) = &self.text {
            write!(f, " ({} characters)", text.chars().count())?;
        }
        if self.replace {
            f.write_str(" replacing")?;
        }
        Ok(())
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "pc_op", rename_all = "snake_case")]
pub enum PcCall {
    Status,
    Apps,
    Read {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        find: Option<String>,
    },
    Use {
        app: String,
        goal: String,
        minutes: u32,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        seen: Option<PcSeen>,
    },
    Act {
        steps: Vec<PcAct>,
    },
    Release,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PcLease {
    pub app: String,
    pub exe: String,
    pub goal: String,
    pub session: SessionId,
    pub ends_ms: UnixMs,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct PcStatus {
    pub on: bool,
    pub supported: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub lease: Option<PcLease>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PcAppRow {
    pub name: String,
    pub pid: u32,
    pub windows: u32,
}

#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PcRow {
    pub at: u32,
    pub depth: u8,
    pub role: String,
    pub name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub chars: Option<usize>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub on: Option<bool>,
    pub enabled: bool,
    pub can: Vec<PcVerb>,
}

impl fmt::Debug for PcRow {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "e{} {}", self.at, self.role)
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PcView {
    pub app: String,
    pub ends_ms: UnixMs,
    pub rows: Vec<PcRow>,
    pub more: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "pc_r", content = "value", rename_all = "snake_case")]
pub enum PcReply {
    Status(PcStatus),
    Apps {
        rows: Vec<PcAppRow>,
        hidden: usize,
        lease: Option<PcLease>,
    },
    Read(PcView),
    Granted(PcLease),
    Acted {
        app: String,
        steps: usize,
    },
    Released {
        app: Option<String>,
    },
    Refused(SurfaceError),
}
