//! What every project is doing right now: one row per project, derived by the daemon.

use serde::{Deserialize, Serialize};

use crate::{ProjectId, UnixMs};

/// Hub kind of a row change; the topic is `project:<id>` and the payload a [`ProjectActivity`].
pub const ACTIVITY_EVENT: &str = "project.activity";

/// How the newest finished turn of a project ended.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ActivityEnd {
    Completed,
    Failed,
    Interrupted,
}

impl ActivityEnd {
    pub fn word(self) -> &'static str {
        match self {
            ActivityEnd::Completed => "completed",
            ActivityEnd::Failed => "failed",
            ActivityEnd::Interrupted => "interrupted",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProjectActivity {
    pub project: ProjectId,
    /// Sessions with an open turn, head sessions included.
    pub running: u32,
    /// Live approvals plus sessions waiting on a plan answer.
    pub needs_you: u32,
    pub last_end_ms: Option<UnixMs>,
    pub last_end: Option<ActivityEnd>,
}

impl ProjectActivity {
    pub fn quiet(project: ProjectId) -> Self {
        Self {
            project,
            running: 0,
            needs_you: 0,
            last_end_ms: None,
            last_end: None,
        }
    }

    /// Nothing running, nothing waiting and no turn ever ended: not worth a row.
    pub fn is_blank(&self) -> bool {
        self.running == 0 && self.needs_you == 0 && self.last_end_ms.is_none()
    }
}
