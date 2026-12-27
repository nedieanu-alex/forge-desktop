//! UI-side Hydra head state. Daemon events are folded here; egui never appears.

use std::collections::BTreeMap;

use forge_core::hydra::{HeadEvent, HeadId, HeadPhase, HeadRow, HeadsView, PairView, ROLES};
use forge_core::{SessionId, engine::EngineEvent};

use crate::heads::lines::{HeadLineKind, HeadLines, activity_for_event};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum HeadTab {
    #[default]
    Activity,
    Diff,
}

#[derive(Clone, Debug)]
pub struct HeadUi {
    pub row: HeadRow,
    pub lines: HeadLines,
    pub tab: HeadTab,
    pub diff_asked: bool,
    /// The agent's name, where the pair has told it.
    agent_name: Option<String>,
    empty_diff_at: Option<(u32, u32, u32)>,
}

pub const NO_CHANGES_NOTE: &str = "No changes in this head yet.";

impl HeadUi {
    fn new(row: HeadRow) -> Self {
        Self {
            row,
            lines: HeadLines::default(),
            tab: HeadTab::default(),
            diff_asked: false,
            agent_name: None,
            empty_diff_at: None,
        }
    }

    /// What to call the head's agent. The five built-in ids are words already; another
    /// agent goes by its name, and by its id only when the name is not known.
    pub fn role_word(&self) -> &str {
        self.agent_name
            .as_deref()
            .unwrap_or_else(|| self.row.role.as_str())
    }

    pub fn task(&self) -> String {
        self.row
            .task
            .as_deref()
            .map(str::trim)
            .filter(|task| !task.is_empty())
            .map_or_else(|| head_display_name(&self.row), str::to_owned)
    }

    pub fn last_step(&self) -> Option<&str> {
        self.lines
            .lines()
            .iter()
            .rev()
            .find(|line| matches!(line.kind, HeadLineKind::Tool | HeadLineKind::Success))
            .map(|line| step_text(&line.text))
    }

    pub fn age_ms(&self, now: i64) -> i64 {
        if self.row.created_ms <= 0 {
            return 0;
        }
        (now - self.row.created_ms).max(0)
    }

    pub fn is_open(&self) -> bool {
        self.row.phase != HeadPhase::Closed
    }

    pub fn state_word(&self) -> &'static str {
        if self.row.merged {
            return "merged";
        }
        match self.row.phase {
            HeadPhase::Running => "running",
            HeadPhase::Paused => "waiting",
            HeadPhase::Done => "done",
            HeadPhase::Failed => "failed",
            HeadPhase::Escaped => "escaped",
            HeadPhase::Closed => "closed",
        }
    }

    pub fn change_marks(&self) -> (u32, u32, u32) {
        (self.row.added, self.row.removed, self.row.commits)
    }

    fn replace_row(&mut self, row: HeadRow) {
        let before = self.change_marks();
        self.row = row;
        if self.change_marks() != before {
            self.diff_asked = false;
        }
    }

    pub fn note_diff(&mut self, empty: bool) {
        self.empty_diff_at = empty.then(|| self.change_marks());
    }

    pub fn empty_diff_note(&self) -> Option<&'static str> {
        (self.empty_diff_at == Some(self.change_marks())).then_some(NO_CHANGES_NOTE)
    }
}

#[derive(Clone, Debug, Default)]
pub struct HeadsModel {
    pair: Option<PairView>,
    heads: BTreeMap<HeadId, HeadUi>,
}

impl HeadsModel {
    pub fn pair(&self) -> Option<&PairView> {
        self.pair.as_ref()
    }

    pub fn set_pair(&mut self, pair: Option<PairView>) {
        self.pair = pair;
        self.name_heads();
    }

    /// A name once heard stays: the person may choose another pair while heads work on.
    fn name_heads(&mut self) {
        let Some(pair) = &self.pair else {
            return;
        };
        for head in self.heads.values_mut() {
            let named = pair
                .roles
                .iter()
                .filter(|role| !ROLES.iter().any(|own| own.id == role.id))
                .find(|role| role.id == head.row.role);
            if let Some(role) = named {
                head.agent_name = Some(role.label.clone());
            }
        }
    }

    pub fn rows(&self) -> impl Iterator<Item = &HeadUi> {
        self.heads.values()
    }

    pub fn has_session(&self, session: SessionId) -> bool {
        self.heads.values().any(|head| head.row.session == session)
    }

    pub fn rows_mut(&mut self) -> impl Iterator<Item = &mut HeadUi> {
        self.heads.values_mut()
    }

    pub fn head(&self, id: HeadId) -> Option<&HeadUi> {
        self.heads.get(&id)
    }

    pub fn head_mut(&mut self, id: HeadId) -> Option<&mut HeadUi> {
        self.heads.get_mut(&id)
    }

    pub fn running_count(&self) -> usize {
        self.rows()
            .filter(|head| head.row.phase == HeadPhase::Running)
            .count()
    }

    pub fn waiting_count(&self) -> usize {
        self.rows()
            .filter(|head| head.row.phase == HeadPhase::Paused)
            .count()
    }

    pub fn closed_count(&self) -> usize {
        self.rows().filter(|head| !head.is_open()).count()
    }

    pub fn done_count(&self) -> usize {
        self.rows()
            .filter(|head| head.row.phase == HeadPhase::Done)
            .count()
    }

    pub fn open_count(&self) -> usize {
        self.rows().filter(|head| head.is_open()).count()
    }

    pub fn head_of_session(&self, session: SessionId) -> Option<&HeadUi> {
        self.heads.values().find(|head| head.row.session == session)
    }

    pub fn running_ids(&self) -> Vec<HeadId> {
        self.rows()
            .filter(|head| head.row.phase == HeadPhase::Running)
            .map(|head| head.row.id)
            .collect()
    }

    /// Replace the listed snapshot while preserving stream lines keyed by head id. This is
    /// the reconnect path: a replayed snapshot refreshes rows without duplicating cards.
    pub fn apply_list(&mut self, view: HeadsView) {
        self.pair = view.pair;
        let mut seen = BTreeMap::new();
        for row in view.heads {
            let id = row.id;
            let entry = self
                .heads
                .entry(id)
                .or_insert_with(|| HeadUi::new(row.clone()));
            entry.replace_row(row);
            seen.insert(id, ());
        }
        self.heads.retain(|id, _| seen.contains_key(id));
        self.name_heads();
    }

    pub fn apply_event(&mut self, event: &HeadEvent) {
        match event {
            HeadEvent::Created { head } => {
                let id = head.id;
                let is_new = !self.heads.contains_key(&id);
                let entry = self
                    .heads
                    .entry(id)
                    .or_insert_with(|| HeadUi::new(head.clone()));
                entry.replace_row(head.clone());
                if is_new {
                    entry.lines.push(
                        HeadLineKind::Notice,
                        format!("created as {}", head.slug.as_str()),
                    );
                }
                self.name_heads();
            }
            HeadEvent::Phase { head, phase } => {
                if let Some(entry) = self.heads.get_mut(head) {
                    entry.row.phase = *phase;
                    entry.lines.push(
                        HeadLineKind::Notice,
                        format!("phase: {}", phase_label(*phase)),
                    );
                }
            }
            HeadEvent::Stats {
                head,
                added,
                removed,
                commits,
                files,
            } => {
                if let Some(entry) = self.heads.get_mut(head) {
                    let mut row = entry.row.clone();
                    row.added = *added;
                    row.removed = *removed;
                    row.commits = *commits;
                    row.files = *files;
                    entry.replace_row(row);
                }
            }
            HeadEvent::Merged { head, .. } => {
                if let Some(entry) = self.heads.get_mut(head) {
                    entry.row.merged = true;
                    entry.row.phase = HeadPhase::Done;
                    entry.lines.push(HeadLineKind::Notice, "merged");
                }
            }
            HeadEvent::Notice { notice } => {
                if let Some(entry) = self.heads.get_mut(&notice.head) {
                    entry.lines.push(HeadLineKind::Notice, notice.text.clone());
                }
            }
            HeadEvent::Closed { head } => {
                if let Some(entry) = self.heads.get_mut(head) {
                    entry.row.phase = HeadPhase::Closed;
                    entry.lines.push(HeadLineKind::Notice, "closed");
                }
            }
            HeadEvent::Escape { head, reason } => {
                if let Some(entry) = self.heads.get_mut(head) {
                    entry.row.phase = HeadPhase::Escaped;
                    entry
                        .lines
                        .push(HeadLineKind::Error, format!("escaped: {reason}"));
                }
            }
        }
    }

    /// Fold one engine event for the head session it belongs to. Returns true when a head
    /// consumed it, so transcript state can avoid treating hidden head sessions as foreign.
    pub fn apply_engine_event(&mut self, session: SessionId, event: &EngineEvent) -> bool {
        let Some(head) = self
            .heads
            .values_mut()
            .find(|head| head.row.session == session)
        else {
            return false;
        };
        if let Some(activity) = activity_for_event(event) {
            head.row.now = Some(activity);
        }
        head.lines.apply_engine_event(event)
    }
}

fn phase_label(phase: HeadPhase) -> &'static str {
    match phase {
        HeadPhase::Running => "running",
        HeadPhase::Paused => "paused",
        HeadPhase::Done => "done",
        HeadPhase::Failed => "failed",
        HeadPhase::Escaped => "escaped",
        HeadPhase::Closed => "closed",
    }
}

pub fn head_display_name(row: &HeadRow) -> String {
    format!("Head {}", row.id.0)
}

pub fn role_verb<'a>(model: &'a HeadsModel, row: &HeadRow) -> &'a str {
    match row.phase {
        HeadPhase::Running => model
            .pair
            .as_ref()
            .and_then(|pair| pair.roles.iter().find(|role| role.id == row.role))
            .map(|role| role.verb.as_str())
            .or_else(|| {
                ROLES
                    .iter()
                    .find(|role| role.id == row.role)
                    .map(|role| role.verb)
            })
            .unwrap_or("working"),
        HeadPhase::Paused => "waiting",
        HeadPhase::Done => "done",
        HeadPhase::Failed => "failed",
        HeadPhase::Escaped => "escaped",
        HeadPhase::Closed => "closed",
    }
}

fn step_text(line: &str) -> &str {
    line.strip_prefix('→')
        .or_else(|| line.strip_prefix('✓'))
        .unwrap_or(line)
        .trim_start()
}

pub fn age_label(age_ms: i64) -> String {
    let minutes = age_ms.max(0) / 60_000;
    match minutes {
        0 => "under 1 min".to_owned(),
        1..=59 => format!("{minutes} min"),
        _ if minutes % 60 == 0 => format!("{} h", minutes / 60),
        _ => format!("{} h {} min", minutes / 60, minutes % 60),
    }
}
