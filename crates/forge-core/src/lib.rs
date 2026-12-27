use std::path::PathBuf;
use std::time::{SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};

pub mod acp;
pub mod agent;
pub mod alone;
pub mod attach;
pub mod bench_verdict;
pub mod brain;
pub mod browser;
pub mod editor_files;
pub mod engine;
pub mod goal;
pub mod hydra;
pub mod index;
pub mod ipc;
pub mod ipc_activity;
pub mod ipc_artifacts;
pub mod ipc_brain;
pub mod ipc_browser;
pub mod ipc_editor;
pub mod ipc_evidence;
pub mod ipc_health;
pub mod ipc_index;
pub mod ipc_m8;
pub mod ipc_pc;
pub mod ipc_plugins;
pub mod ipc_remote;
pub mod ipc_repo;
pub mod ipc_seo;
pub mod ipc_seo_deep;
pub mod ipc_session;
pub mod ipc_settings;
pub mod ipc_term;
pub mod ipc_view;
pub mod ipc_workflow;
pub mod ledger;
pub mod question;
pub mod release;
pub mod remote_policy;
pub mod settings;
pub mod settings_pages;
pub mod surface;
pub mod title;
pub mod ui_drive;
pub mod views_m8;
pub mod voice_pack;

pub type UnixMs = i64;

/// The current time as [`UnixMs`]. A clock before 1970 reads as 0.
pub fn now_ms() -> UnixMs {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| i64::try_from(d.as_millis()).unwrap_or(i64::MAX))
        .unwrap_or(0)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(transparent)]
pub struct ProjectId(pub i64);

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(transparent)]
pub struct SessionId(pub i64);

/// Position of an event in the global event log; strictly increasing.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(transparent)]
pub struct EventSeq(pub u64);

/// What an event is about, for example `daemon`, `project:3` or `session:7`.
#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(transparent)]
pub struct Topic(String);

impl Topic {
    pub fn new(s: impl Into<String>) -> Self {
        Topic(s.into())
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }

    pub fn daemon() -> Self {
        Topic::new("daemon")
    }

    pub fn project(id: ProjectId) -> Self {
        Topic(format!("project:{}", id.0))
    }

    pub fn session(id: SessionId) -> Self {
        Topic(format!("session:{}", id.0))
    }

    pub fn heads(id: SessionId) -> Self {
        Topic(format!("heads:{}", id.0))
    }

    pub fn site(id: ipc_seo::SiteId) -> Self {
        Topic(format!("site:{}", id.0))
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Project {
    pub id: ProjectId,
    pub root: PathBuf,
    pub name: String,
    pub created_at_ms: UnixMs,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Session {
    pub id: SessionId,
    pub project: ProjectId,
    pub title: String,
    pub created_at_ms: UnixMs,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct NewEvent {
    pub topic: Topic,
    pub kind: String,
    pub payload: serde_json::Value,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Event {
    pub seq: EventSeq,
    pub at_ms: UnixMs,
    pub topic: Topic,
    pub kind: String,
    pub payload: serde_json::Value,
}
