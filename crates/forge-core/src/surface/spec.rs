use std::path::PathBuf;

use serde::{Deserialize, Serialize};

use super::error::{SurfaceError, SurfaceErrorCode};
use super::schema::Schema;
use crate::agent::{SessionRow, TurnId};
use crate::ipc::{Reply, Request};
use crate::{Event, ProjectId, SessionId, UnixMs};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Class {
    Read,
    Write,
    External,
    Destructive,
    Admin,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Scope {
    App,
    Project,
    Site,
    Session,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Undo {
    None,
    Token,
    Checkpoint,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TargetSession {
    pub row: SessionRow,
    pub running_turn: Option<TurnId>,
    pub is_head: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BindCtx {
    pub project: ProjectId,
    pub root: PathBuf,
    pub caller: Option<SessionId>,
    pub session: Option<TargetSession>,
}

impl BindCtx {
    pub fn project(project: ProjectId) -> Self {
        Self {
            project,
            root: PathBuf::new(),
            caller: None,
            session: None,
        }
    }
}

#[derive(Debug, Clone, Copy)]
pub struct RenderCtx {
    pub now_ms: UnixMs,
    pub rev: u64,
    pub only_project: Option<ProjectId>,
    pub caller: Option<SessionId>,
}

pub type BindFn = fn(&serde_json::Value, &BindCtx) -> Result<Request, SurfaceError>;

pub struct ActionSpec {
    pub id: &'static str,
    pub feature: &'static str,
    pub help: &'static str,
    pub label: &'static str,
    pub class: Class,
    pub scope: Scope,
    pub input: Schema,
    pub output: &'static str,
    pub example: &'static str,
    pub errors: &'static [SurfaceErrorCode],
    pub undo: Undo,
    pub bind: BindFn,
    pub render: fn(Reply, &serde_json::Value, &RenderCtx) -> Result<ActOutcome, SurfaceError>,
    pub self_service: bool,
    pub person: Option<&'static str>,
}

pub struct ResourceSpec {
    pub id: &'static str,
    pub feature: &'static str,
    pub help: &'static str,
    pub label: &'static str,
    pub scope: Scope,
    pub params: Schema,
    pub fields: &'static [&'static str],
    pub bind: BindFn,
    pub render: fn(Reply, &serde_json::Value, &RenderCtx) -> Result<ReadOutcome, SurfaceError>,
}

pub struct EventSpec {
    pub topic: &'static str,
    pub feature: &'static str,
    pub help: &'static str,
    pub hub_kind: &'static str,
    pub render: fn(&Event) -> Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ActOutcome {
    pub text: String,
    pub data: serde_json::Value,
    pub undo: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ReadOutcome {
    pub text: String,
    pub data: serde_json::Value,
    pub rev: u64,
    pub more: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct WaitOutcome {
    pub lines: Vec<String>,
    pub timed_out: bool,
    pub rev: u64,
}
