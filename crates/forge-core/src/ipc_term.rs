//! Terminal IPC types. PTY bytes are base64 strings at the wire boundary and typed bytes inside.

use std::path::PathBuf;

use base64::Engine as _;
use serde::{Deserialize, Deserializer, Serialize, Serializer};

use crate::{ProjectId, SessionId};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(transparent)]
pub struct TermId(pub u64);

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TermKind {
    Shell,
    DevServer,
    Task,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct TermSize {
    pub cols: u16,
    pub rows: u16,
}

impl TermSize {
    pub fn new(cols: u16, rows: u16) -> Result<Self, String> {
        if cols == 0 || rows == 0 || cols > 500 || rows > 500 {
            return Err("terminal size must be within 1..=500 rows and columns".into());
        }
        Ok(Self { cols, rows })
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TermSpec {
    pub project: ProjectId,
    pub cwd: PathBuf,
    pub kind: TermKind,
    pub size: TermSize,
    /// A command line to run through the shell. `None` opens an interactive shell.
    pub command: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub opened_by: Option<SessionId>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TermExit {
    pub code: Option<u32>,
    pub signal: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TermInfo {
    pub id: TermId,
    pub project: ProjectId,
    pub kind: TermKind,
    pub cwd: PathBuf,
    pub shell: PathBuf,
    pub size: TermSize,
    pub running: bool,
    pub exit: Option<TermExit>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub opened_by: Option<SessionId>,
}

/// A byte chunk encoded once at the IPC boundary.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TermBytes(Vec<u8>);

impl TermBytes {
    pub fn new(bytes: Vec<u8>) -> Self {
        Self(bytes)
    }

    pub fn as_slice(&self) -> &[u8] {
        &self.0
    }

    pub fn into_vec(self) -> Vec<u8> {
        self.0
    }

    /// Encoded length on the wire.
    pub fn len(&self) -> usize {
        self.0.len()
    }

    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }
}

impl Serialize for TermBytes {
    fn serialize<S>(&self, serializer: S) -> Result<S::Ok, S::Error>
    where
        S: Serializer,
    {
        serializer.serialize_str(&base64::engine::general_purpose::STANDARD.encode(&self.0))
    }
}

impl<'de> Deserialize<'de> for TermBytes {
    fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
    where
        D: Deserializer<'de>,
    {
        let text = String::deserialize(deserializer)?;
        let bytes = base64::engine::general_purpose::STANDARD
            .decode(text)
            .map_err(serde::de::Error::custom)?;
        Ok(Self(bytes))
    }
}

/// Terminal requests. Byte input is base64 at the wire boundary through [`TermBytes`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "op", rename_all = "snake_case")]
pub enum TermRequest {
    Open {
        spec: TermSpec,
    },
    Close {
        terminal: TermId,
    },
    List {
        project: ProjectId,
    },
    Input {
        terminal: TermId,
        data: TermBytes,
    },
    Resize {
        terminal: TermId,
        size: TermSize,
    },
    /// Subscribe to output. The reply carries an atomic replay snapshot and live frames follow.
    Subscribe {
        terminal: TermId,
    },
    Snapshot {
        terminal: TermId,
    },
    State {
        terminal: TermId,
    },
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "op", rename_all = "snake_case")]
pub enum TermReply {
    Opened {
        terminal: TermInfo,
    },
    Closed,
    Listed {
        terminals: Vec<TermInfo>,
    },
    Written,
    Resized,
    Snapshot {
        terminal: TermId,
        /// Absolute byte sequence immediately after `data`.
        next_seq: u64,
        /// Replay bytes. The first byte may be an injected reset after ring wrap.
        data: TermBytes,
    },
    Subscribed {
        sub: crate::ipc::SubId,
        terminal: TermId,
        /// Absolute byte sequence immediately after `data`.
        next_seq: u64,
        /// Replay bytes. The first byte may be an injected reset after ring wrap.
        data: TermBytes,
    },
    State {
        terminal: TermInfo,
    },
}
