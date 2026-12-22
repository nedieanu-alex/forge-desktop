//! What the window knows about every project's work: one row each from the daemon, and when
//! the person last looked. The dots in the project menu and the title bar come from here.

use std::collections::{BTreeMap, HashMap};

use egui::Color32;
use forge_core::ipc_activity::{ACTIVITY_EVENT, ActivityEnd, ProjectActivity};
use forge_core::{Event, ProjectId, UnixMs, now_ms};
use serde::{Deserialize, Serialize};

use crate::theme::Colors;

/// What one project shows. Priority: needs you, then running, then finished, then nothing.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum ProjectBadge {
    #[default]
    None,
    Running,
    NeedsYou,
    Finished {
        failed: bool,
    },
}

impl ProjectBadge {
    pub fn is_some(self) -> bool {
        self != ProjectBadge::None
    }

    pub fn word(self) -> &'static str {
        match self {
            ProjectBadge::None => "",
            ProjectBadge::Running => "running",
            ProjectBadge::NeedsYou => "needs you",
            ProjectBadge::Finished { failed: false } => "finished",
            ProjectBadge::Finished { failed: true } => "failed",
        }
    }

    pub fn color(self, colors: &Colors) -> Option<Color32> {
        match self {
            ProjectBadge::None => None,
            ProjectBadge::Running => Some(colors.ok),
            ProjectBadge::NeedsYou => Some(colors.warn),
            ProjectBadge::Finished { failed: false } => Some(colors.review),
            ProjectBadge::Finished { failed: true } => Some(colors.error),
        }
    }

    pub fn strongest(badges: impl IntoIterator<Item = ProjectBadge>) -> ProjectBadge {
        badges
            .into_iter()
            .max_by_key(|badge| badge.rank())
            .unwrap_or_default()
    }

    fn rank(self) -> u8 {
        match self {
            ProjectBadge::None => 0,
            ProjectBadge::Finished { .. } => 1,
            ProjectBadge::Running => 2,
            ProjectBadge::NeedsYou => 3,
        }
    }

    pub fn label(self, name: &str) -> String {
        match self {
            ProjectBadge::None => name.to_owned(),
            other => format!("{name}, {}", other.word()),
        }
    }
}

#[derive(Debug, Default, Serialize, Deserialize)]
#[serde(default)]
struct SeenFile {
    /// Ends before this are old news: set once, the first time the window ran.
    baseline: UnixMs,
    seen: BTreeMap<i64, UnixMs>,
}

#[derive(Debug, Default)]
pub struct ActivityBook {
    rows: HashMap<ProjectId, ProjectActivity>,
    names: HashMap<ProjectId, String>,
    seen: HashMap<ProjectId, UnixMs>,
    baseline: UnixMs,
    seen_loaded: bool,
    seen_dirty: bool,
    pub requested: bool,
    pub seen_requested: bool,
    fresh: Vec<(ProjectActivity, String)>,
    snapshot: Option<Vec<ProjectActivity>>,
}

impl ActivityBook {
    pub fn reset_connection(&mut self) {
        self.requested = false;
    }

    pub fn apply_snapshot(&mut self, rows: &[ProjectActivity], names: &[(ProjectId, String)]) {
        self.rows = rows.iter().map(|row| (row.project, row.clone())).collect();
        for (id, name) in names {
            self.names.insert(*id, name.clone());
        }
        self.snapshot = Some(rows.to_vec());
        self.fresh.clear();
    }

    /// Fold one hub event. `true` when it was a `project.activity` row.
    pub fn apply_event(&mut self, event: &Event) -> bool {
        if event.kind != ACTIVITY_EVENT {
            return false;
        }
        let Ok(row) = serde_json::from_value::<ProjectActivity>(event.payload.clone()) else {
            return true;
        };
        let name = event
            .payload
            .get("name")
            .and_then(serde_json::Value::as_str)
            .map(str::to_owned);
        if let Some(name) = &name {
            self.names.insert(row.project, name.clone());
        }
        self.rows.insert(row.project, row.clone());
        let name = self.name_of(row.project);
        self.fresh.push((row, name));
        true
    }

    pub fn take_fresh(&mut self) -> Vec<(ProjectActivity, String)> {
        std::mem::take(&mut self.fresh)
    }

    pub fn take_snapshot(&mut self) -> Option<Vec<ProjectActivity>> {
        self.snapshot.take()
    }

    pub fn name_of(&self, project: ProjectId) -> String {
        self.names
            .get(&project)
            .cloned()
            .unwrap_or_else(|| format!("project #{}", project.0))
    }

    pub fn row(&self, project: ProjectId) -> Option<&ProjectActivity> {
        self.rows.get(&project)
    }

    pub fn rows(&self) -> impl Iterator<Item = &ProjectActivity> {
        self.rows.values()
    }

    fn seen_of(&self, project: ProjectId) -> UnixMs {
        self.seen.get(&project).copied().unwrap_or(self.baseline)
    }

    /// What the project shows. A finished turn counts only once the saved "last looked" times
    /// are read, and only while nothing runs or waits.
    pub fn badge(&self, project: ProjectId) -> ProjectBadge {
        let Some(row) = self.rows.get(&project) else {
            return ProjectBadge::None;
        };
        if row.needs_you > 0 {
            return ProjectBadge::NeedsYou;
        }
        if row.running > 0 {
            return ProjectBadge::Running;
        }
        match row.last_end_ms {
            Some(end) if self.seen_loaded && end > self.seen_of(project) => {
                ProjectBadge::Finished {
                    failed: row.last_end == Some(ActivityEnd::Failed),
                }
            }
            _ => ProjectBadge::None,
        }
    }

    /// Running agents (sessions with an open turn, heads included) in projects other than `open`.
    pub fn running_elsewhere(&self, open: Option<ProjectId>) -> u32 {
        self.rows
            .values()
            .filter(|row| Some(row.project) != open)
            .map(|row| row.running)
            .sum()
    }

    pub fn mark_seen(&mut self, project: ProjectId) {
        let Some(end) = self.rows.get(&project).and_then(|row| row.last_end_ms) else {
            return;
        };
        if end > self.seen_of(project) {
            self.seen.insert(project, end);
            self.seen_dirty = true;
        }
    }

    /// Take in the saved "last looked" times. With none saved, nothing that ended before now
    /// is news.
    pub fn load_seen(&mut self, json: Option<&str>) {
        let file = json.and_then(|json| serde_json::from_str::<SeenFile>(json).ok());
        match file {
            Some(file) => {
                self.baseline = file.baseline;
                for (project, at) in file.seen {
                    let entry = self.seen.entry(ProjectId(project)).or_insert(at);
                    *entry = (*entry).max(at);
                }
            }
            None => {
                self.baseline = self.baseline.max(now_ms());
                self.seen_dirty = true;
            }
        }
        self.seen_loaded = true;
    }

    pub fn take_seen_json(&mut self) -> Option<String> {
        if !self.seen_dirty || !self.seen_loaded {
            return None;
        }
        self.seen_dirty = false;
        let file = SeenFile {
            baseline: self.baseline,
            seen: self
                .seen
                .iter()
                .map(|(project, at)| (project.0, *at))
                .collect(),
        };
        serde_json::to_string(&file).ok()
    }

    pub fn seen_loaded(&self) -> bool {
        self.seen_loaded
    }
}
