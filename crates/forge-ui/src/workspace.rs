//! What the window keeps for a project it is not showing. Switching project parks a small
//! snapshot (strings and numbers, no live editor, transcript model or thread) and brings it
//! back on return; the same snapshot is written to the data folder so a restart or a crash
//! loses nothing either.

use std::collections::{BTreeMap, BTreeSet, HashMap, VecDeque};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use forge_core::agent::SessionSettings;
use forge_core::ipc_repo::DiffSide;
use forge_core::{ProjectId, SessionId};
use serde::{Deserialize, Serialize};

use crate::editor::{Document, LineEnding, SaveMode, SaveOutcome, UndoHistory};
use crate::ide::UnsavedBlock;
use crate::ide::bottom::BottomTab;
use crate::ide::right::RightTab;

pub const PARKED_IN_MEMORY: usize = 8;
pub const MAX_DRAFT_BYTES: usize = 64 * 1024;
pub const MAX_UNSAVED_FILE_BYTES: usize = 2 * 1024 * 1024;
pub const MAX_UNSAVED_PROJECT_BYTES: usize = 16 * 1024 * 1024;
pub const SAVE_QUIET: Duration = Duration::from_millis(1500);

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct ParkedDraft {
    pub text: String,
    pub attachments: Vec<PathBuf>,
    pub queued: Vec<ParkedQueued>,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct ParkedQueued {
    pub prompt: String,
    pub attachments: Vec<PathBuf>,
}

impl ParkedDraft {
    pub fn is_empty(&self) -> bool {
        self.text.is_empty() && self.attachments.is_empty() && self.queued.is_empty()
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct ParkedScroll {
    pub offset: f32,
    pub stick_to_bottom: bool,
}

/// An edited buffer: its text, and the disk fingerprint it was loaded from so the
/// changed-on-disk protection still sees a file something else wrote meanwhile.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct DirtyBuffer {
    /// Stored as its own file, never inside the JSON.
    #[serde(skip)]
    pub text: String,
    pub disk_hash: Option<u64>,
    pub line_ending: LineEnding,
    pub bom: bool,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct FindSnapshot {
    pub open: bool,
    pub replace_open: bool,
    pub query: String,
    pub replacement: String,
    pub case_sensitive: bool,
    pub regex: bool,
    pub whole_word: bool,
    pub current: usize,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct TabSnapshot {
    pub path: PathBuf,
    pub cursor: usize,
    pub selection_anchor: Option<usize>,
    pub scroll_y: f32,
    pub x_scroll_chars: usize,
    pub find: Option<FindSnapshot>,
    #[serde(
        skip_serializing_if = "Option::is_none",
        deserialize_with = "crate::editor::undo_wire::lenient_history"
    )]
    pub history: Option<UndoHistory>,
    pub dirty: Option<DirtyBuffer>,
}

impl Default for TabSnapshot {
    fn default() -> Self {
        Self {
            path: PathBuf::new(),
            cursor: 0,
            selection_anchor: None,
            scroll_y: 0.0,
            x_scroll_chars: 0,
            find: None,
            history: None,
            dirty: None,
        }
    }
}

pub const PARK_HISTORY_PROJECT_BYTES: usize = 2 * 1024 * 1024;

pub fn cap_project_history(tabs: &mut [TabSnapshot], active: usize) {
    let mut budget = PARK_HISTORY_PROJECT_BYTES;
    let order = std::iter::once(active).chain((0..tabs.len()).filter(|index| *index != active));
    let order: Vec<usize> = order.collect();
    for index in order {
        let Some(tab) = tabs.get_mut(index) else {
            continue;
        };
        let cost = tab.history.as_ref().map_or(0, UndoHistory::cost);
        if cost > budget {
            tab.history = None;
        } else {
            budget -= cost;
        }
    }
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct ParkedScm {
    pub selected: Option<(String, DiffSide)>,
    pub commit_message: String,
    pub scroll: f32,
}

impl ParkedScm {
    pub fn is_empty(&self) -> bool {
        *self == Self::default()
    }
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct ParkedAutomations {
    pub text: String,
    pub original: String,
    pub base_hash: Option<String>,
    pub new: bool,
    pub slug: String,
    pub seed: (String, String),
    pub open: Option<(ProjectId, String)>,
    pub yaml_mode: bool,
    pub describe: String,
    pub template: Option<(String, std::collections::BTreeMap<String, String>)>,
}

impl ParkedAutomations {
    pub fn label(&self) -> String {
        if !self.new && self.text == self.original {
            return "Workflow description".to_owned();
        }
        let name = if self.new {
            if self.slug.is_empty() {
                "new workflow"
            } else {
                &self.slug
            }
        } else {
            self.open
                .as_ref()
                .map_or("workflow", |(_, slug)| slug.as_str())
        };
        format!("Workflow file {name}")
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct TextPiece {
    pub run: u16,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub was: Option<String>,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct ParkedNodeDraft {
    pub board: String,
    pub fid: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub piece: Option<TextPiece>,
    pub text: String,
    pub base_rev: u64,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct ParkedConflict {
    pub board: String,
    pub who: String,
    pub current: Option<u64>,
    pub gone: bool,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct ParkedArtifacts {
    pub open: Option<String>,
    pub board: Option<String>,
    pub selected: Option<(String, String)>,
    pub tab: u8,
    pub filter: u8,
    pub collapsed: BTreeSet<String>,
    pub zoom: u16,
    pub agent_input: String,
    pub comment_input: String,
    pub new_design: Option<String>,
    pub adding_board: bool,
    pub drafts: Vec<ParkedNodeDraft>,
    pub conflicts: Vec<ParkedConflict>,
}

impl ParkedArtifacts {
    pub fn unsaved_labels(&self) -> Vec<String> {
        let mut labels: Vec<String> = self
            .drafts
            .iter()
            .map(|draft| format!("Canvas text edit on board {}", draft.board))
            .collect();
        if !self.agent_input.trim().is_empty() {
            labels.push("Canvas message to the agent".to_owned());
        }
        if !self.comment_input.trim().is_empty() {
            labels.push("Canvas comment".to_owned());
        }
        labels
    }

    pub fn is_default(&self) -> bool {
        *self == Self::default()
    }
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct ParkedEvidence {
    pub open: Option<i64>,
    pub tab: u8,
    pub target: String,
    pub note_input: String,
}

impl ParkedEvidence {
    pub fn is_default(&self) -> bool {
        *self == Self::default()
    }
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct EditorSnapshot {
    pub tabs: Vec<TabSnapshot>,
    pub active: usize,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum ParkedSide {
    Explorer,
    SourceControl,
    #[serde(other)]
    Other,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct ParkedWorkspace {
    pub selected: Option<SessionId>,
    pub no_session_draft: ParkedDraft,
    pub no_session_settings: Option<SessionSettings>,
    #[serde(skip_serializing_if = "ParkedDraft::is_empty")]
    pub assistant_draft: ParkedDraft,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub assistant_settings: Option<SessionSettings>,
    pub drafts: BTreeMap<SessionId, ParkedDraft>,
    pub editor: EditorSnapshot,
    pub explorer_open: BTreeSet<PathBuf>,
    pub activity: Option<ParkedSide>,
    pub right_tab: Option<RightTab>,
    pub bottom_tab: Option<BottomTab>,
    pub transcript_scroll: BTreeMap<SessionId, ParkedScroll>,
    pub explorer_selected: Option<PathBuf>,
    pub explorer_scroll: f32,
    pub terminal_active: Option<u64>,
    pub scm: Option<ParkedScm>,
    pub automations: Option<ParkedAutomations>,
    pub artifacts: Option<ParkedArtifacts>,
    pub evidence: Option<ParkedEvidence>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub browser_tab: Option<forge_core::browser::TabId>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub browser_order: Vec<forge_core::browser::TabId>,
}

/// A workspace split into what the writer thread stores: one JSON file and one text file per
/// unsaved buffer, numbered by tab index.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct SavedWorkspace {
    pub json: String,
    pub unsaved: Vec<(u32, String)>,
    pub skipped: Vec<String>,
}

impl ParkedWorkspace {
    pub fn unsaved_paths(&self) -> Vec<PathBuf> {
        self.editor
            .tabs
            .iter()
            .filter(|tab| tab.dirty.is_some())
            .map(|tab| tab.path.clone())
            .collect()
    }

    pub fn unsaved_drafts(&self) -> Vec<String> {
        let mut labels = Vec::new();
        if let Some(automations) = &self.automations {
            labels.push(automations.label());
        }
        if let Some(artifacts) = &self.artifacts {
            labels.extend(artifacts.unsaved_labels());
        }
        labels
    }

    pub fn holds_typed_text(&self) -> bool {
        let blank = |text: &str| text.trim().is_empty();
        !self.unsaved_paths().is_empty()
            || !self.unsaved_drafts().is_empty()
            || !self.no_session_draft.is_empty()
            || !self.assistant_draft.is_empty()
            || self.drafts.values().any(|draft| !draft.is_empty())
            || self
                .scm
                .as_ref()
                .is_some_and(|scm| !blank(&scm.commit_message))
            || self
                .evidence
                .as_ref()
                .is_some_and(|seen| !blank(&seen.note_input))
    }

    /// Write every unsaved buffer to its file in `root`, as saving a live tab does: a file that
    /// something else changed since the buffer was read is left alone and returned with why.
    /// Buffers that were written are clean tabs afterwards.
    pub fn save_unsaved(&mut self, root: &Path) -> Vec<(PathBuf, UnsavedBlock)> {
        let mut blocked = Vec::new();
        for tab in &mut self.editor.tabs {
            let Some(dirty) = &tab.dirty else {
                continue;
            };
            let target = if tab.path.is_absolute() {
                tab.path.clone()
            } else {
                root.join(&tab.path)
            };
            let mut document = Document::from_unsaved(
                &target,
                &dirty.text,
                dirty.line_ending,
                dirty.bom,
                dirty.disk_hash,
            );
            match document.save(SaveMode::IfUnchangedOnDisk) {
                Ok(SaveOutcome::Saved | SaveOutcome::Unchanged) => tab.dirty = None,
                Ok(SaveOutcome::Conflict) => {
                    blocked.push((tab.path.clone(), UnsavedBlock::ChangedOnDisk));
                }
                Ok(SaveOutcome::ReadOnly) => {
                    blocked.push((tab.path.clone(), UnsavedBlock::ReadOnly));
                }
                Err(err) => {
                    blocked.push((tab.path.clone(), UnsavedBlock::Failed(err.to_string())));
                }
            }
        }
        blocked
    }

    pub fn to_saved(&self) -> SavedWorkspace {
        let mut copy = self.clone();
        let mut skipped = Vec::new();
        for (session, draft) in &mut copy.drafts {
            if draft.text.len() > MAX_DRAFT_BYTES {
                skipped.push(format!(
                    "the draft of session {} ({} KB) is over {} KB",
                    session.0,
                    draft.text.len() / 1024,
                    MAX_DRAFT_BYTES / 1024
                ));
                draft.text.clear();
            }
        }
        for (name, draft) in [
            ("new-session", &mut copy.no_session_draft),
            ("assistant", &mut copy.assistant_draft),
        ] {
            if draft.text.len() > MAX_DRAFT_BYTES {
                skipped.push(format!(
                    "the {name} draft ({} KB) is over {} KB",
                    draft.text.len() / 1024,
                    MAX_DRAFT_BYTES / 1024
                ));
                draft.text.clear();
            }
        }
        let mut unsaved = Vec::new();
        let mut total = 0usize;
        for (index, tab) in copy.editor.tabs.iter_mut().enumerate() {
            let Some(dirty) = tab.dirty.take() else {
                continue;
            };
            let len = dirty.text.len();
            let name = tab.path.display().to_string();
            if len > MAX_UNSAVED_FILE_BYTES {
                skipped.push(format!(
                    "{name} ({} KB) is over the {} MB limit for one unsaved file",
                    len / 1024,
                    MAX_UNSAVED_FILE_BYTES / (1024 * 1024)
                ));
                continue;
            }
            if total + len > MAX_UNSAVED_PROJECT_BYTES {
                skipped.push(format!(
                    "{name} would take this project's unsaved files over {} MB",
                    MAX_UNSAVED_PROJECT_BYTES / (1024 * 1024)
                ));
                continue;
            }
            total += len;
            let Ok(number) = u32::try_from(index) else {
                continue;
            };
            let text = dirty.text.clone();
            tab.dirty = Some(dirty);
            unsaved.push((number, text));
        }
        let json = serde_json::to_string(&copy).unwrap_or_default();
        SavedWorkspace {
            json,
            unsaved,
            skipped,
        }
    }

    /// Rebuild a workspace from its files. `None` when the JSON is unreadable: the caller
    /// starts that project fresh.
    pub fn from_saved(json: &str, unsaved: Vec<(u32, String)>) -> Option<ParkedWorkspace> {
        let mut workspace: ParkedWorkspace = serde_json::from_str(json).ok()?;
        let mut texts: HashMap<u32, String> = unsaved.into_iter().collect();
        for (index, tab) in workspace.editor.tabs.iter_mut().enumerate() {
            let Some(dirty) = &mut tab.dirty else {
                continue;
            };
            match u32::try_from(index).ok().and_then(|n| texts.remove(&n)) {
                Some(text) => dirty.text = text,
                None => tab.dirty = None,
            }
        }
        Some(workspace)
    }
}

pub fn json_holds_text(json: &str) -> bool {
    serde_json::from_str::<ParkedWorkspace>(json)
        .is_ok_and(|ws| !ws.unsaved_paths().is_empty() || !ws.unsaved_drafts().is_empty())
}

pub const LONG_MISSING_MS: i64 = 90 * 24 * 60 * 60 * 1000;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum WorkspaceHome {
    Present,
    Missing,
    MissingLong,
    Unknown,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ListedWorkspace {
    pub project: ProjectId,
    pub holds_text: bool,
    pub home: WorkspaceHome,
}

impl ListedWorkspace {
    pub fn prunable(&self) -> bool {
        !self.holds_text
            && matches!(
                self.home,
                WorkspaceHome::Unknown | WorkspaceHome::MissingLong
            )
    }
}

pub fn judge_home(
    root_present: Option<bool>,
    first_missing_ms: Option<i64>,
    now_ms: i64,
) -> (WorkspaceHome, Option<i64>) {
    match root_present {
        None => (WorkspaceHome::Unknown, None),
        Some(true) => (WorkspaceHome::Present, None),
        Some(false) => {
            let since = first_missing_ms.unwrap_or(now_ms).min(now_ms);
            let home = if now_ms - since >= LONG_MISSING_MS {
                WorkspaceHome::MissingLong
            } else {
                WorkspaceHome::Missing
            };
            (home, Some(since))
        }
    }
}

/// Parked workspaces of projects other than the open one.
#[derive(Default)]
pub struct Workspaces {
    parked: HashMap<ProjectId, ParkedWorkspace>,
    order: VecDeque<ProjectId>,
}

impl Workspaces {
    /// Park a workspace. Returns what was pushed out of memory because more than
    /// [`PARKED_IN_MEMORY`] were parked: the caller keeps those on disk.
    pub fn park(
        &mut self,
        project: ProjectId,
        workspace: ParkedWorkspace,
    ) -> Vec<(ProjectId, ParkedWorkspace)> {
        self.order.retain(|parked| *parked != project);
        self.order.push_back(project);
        self.parked.insert(project, workspace);
        let mut evicted = Vec::new();
        while self.order.len() > PARKED_IN_MEMORY {
            if let Some(oldest) = self.order.pop_front()
                && let Some(workspace) = self.parked.remove(&oldest)
            {
                evicted.push((oldest, workspace));
            }
        }
        evicted
    }

    pub fn take(&mut self, project: ProjectId) -> Option<ParkedWorkspace> {
        self.order.retain(|parked| *parked != project);
        self.parked.remove(&project)
    }

    pub fn get(&self, project: ProjectId) -> Option<&ParkedWorkspace> {
        self.parked.get(&project)
    }

    pub fn get_mut(&mut self, project: ProjectId) -> Option<&mut ParkedWorkspace> {
        self.parked.get_mut(&project)
    }

    pub fn len(&self) -> usize {
        self.parked.len()
    }

    pub fn is_empty(&self) -> bool {
        self.parked.is_empty()
    }

    pub fn unsaved(&self) -> Vec<(ProjectId, PathBuf)> {
        let mut out = Vec::new();
        for project in &self.order {
            if let Some(workspace) = self.parked.get(project) {
                out.extend(
                    workspace
                        .unsaved_paths()
                        .into_iter()
                        .map(|path| (*project, path)),
                );
            }
        }
        out
    }

    pub fn iter(&self) -> impl Iterator<Item = (ProjectId, &ParkedWorkspace)> {
        self.order
            .iter()
            .filter_map(|project| self.parked.get(project).map(|ws| (*project, ws)))
    }
}

/// Decides when the live workspace is worth writing: after something changed and then stayed
/// quiet for [`SAVE_QUIET`].
#[derive(Debug, Default)]
pub struct WorkspaceSaver {
    saved: Option<u64>,
    seen: Option<u64>,
    changed_at: Option<Instant>,
}

impl WorkspaceSaver {
    pub fn poll(&mut self, fingerprint: u64, now: Instant) -> bool {
        if self.seen != Some(fingerprint) {
            self.seen = Some(fingerprint);
            self.changed_at = Some(now);
        }
        match self.changed_at {
            Some(at) if self.saved != Some(fingerprint) && now.duration_since(at) >= SAVE_QUIET => {
                self.saved = Some(fingerprint);
                self.changed_at = None;
                true
            }
            _ => false,
        }
    }

    pub fn pending(&self) -> bool {
        self.changed_at.is_some() && self.saved != self.seen
    }

    pub fn note_saved(&mut self, fingerprint: u64) {
        self.saved = Some(fingerprint);
        self.seen = Some(fingerprint);
        self.changed_at = None;
    }

    pub fn reset(&mut self) {
        *self = Self::default();
    }
}
