use std::time::{Duration, Instant};

use forge_core::engine::TurnEnd;
use forge_core::ipc_session::{AssistantView, AssistantWork};
use forge_core::surface::approval::ApprovalId;
use forge_core::{ProjectId, SessionId};

use crate::agent::PortCommandId;
use crate::transcript::VirtualList;

pub mod open;
pub mod shape;
pub mod view;
pub mod voice;

pub use open::LogoPresses;
pub use shape::{Mood, MoodFacts, mood, next_frame};
pub use voice::{SpeakerMaker, Voice, VoicePrefs};

pub const TITLE: &str = "What should I do?";
pub const HINT: &str = "Ask or tell me what to do";
pub const NO_PROJECT: &str = "I work inside a project. Pick one.";
pub const WORK_TITLE: &str = "Started for you";
pub const SHOW_CHAT: &str = "Show the whole chat";
pub const SUGGESTIONS: [&str; 4] = [
    "What needs me right now?",
    "Start a chat that fixes the failing tests",
    "Run a quick SEO audit of my site",
    "Set up a Hydra team for a new feature",
];

const READ_GAP: Duration = Duration::from_secs(1);
const NOTE_SECONDS: f64 = 8.0;

#[derive(Debug, Clone, PartialEq)]
pub struct Note {
    pub text: String,
    pub until: f64,
}

pub fn ended_line(work: &AssistantWork) -> String {
    let title = &work.title;
    match &work.outcome {
        Some(TurnEnd::Completed { exit_code }) if exit_code.is_none_or(|code| code == 0) => {
            format!("{title} is done.")
        }
        Some(TurnEnd::Interrupted) => format!("{title} was stopped."),
        Some(TurnEnd::TimedOut { .. }) => format!("{title} ran out of time."),
        Some(TurnEnd::Completed { .. } | TurnEnd::Failed { .. }) => {
            format!("{title} stopped with an error.")
        }
        None => format!("{title} ended."),
    }
}

pub struct AssistantState {
    pub presses: LogoPresses,
    pub shape: shape::Shape,
    pub voice: Voice,
    pub exchange: VirtualList,
    view: AssistantView,
    project: Option<ProjectId>,
    read: Option<(ProjectId, PortCommandId)>,
    read_at: Option<Instant>,
    stale: bool,
    note: Option<Note>,
    announced: Vec<ApprovalId>,
    pub opened_at: Option<f64>,
}

impl Default for AssistantState {
    fn default() -> Self {
        AssistantState {
            presses: LogoPresses::default(),
            shape: shape::Shape::default(),
            voice: Voice::default(),
            exchange: VirtualList::new(60.0),
            view: AssistantView::default(),
            project: None,
            read: None,
            read_at: None,
            stale: true,
            note: None,
            announced: Vec::new(),
            opened_at: None,
        }
    }
}

impl AssistantState {
    pub fn session(&self) -> Option<SessionId> {
        self.view.session
    }

    pub fn work(&self) -> &[AssistantWork] {
        &self.view.work
    }

    pub fn bind(&mut self, project: Option<ProjectId>) {
        if self.project != project {
            self.project = project;
            self.view = AssistantView::default();
            self.read = None;
            self.read_at = None;
            self.stale = true;
            self.note = None;
            self.announced.clear();
        }
    }

    pub fn mark_stale(&mut self) {
        self.stale = true;
    }

    pub fn read_due(&self, now: Instant) -> Option<Duration> {
        if !self.stale || self.read.is_some() {
            return None;
        }
        Some(self.read_at.map_or(Duration::ZERO, |at| {
            READ_GAP.saturating_sub(now.duration_since(at))
        }))
    }

    pub fn track_read(&mut self, project: ProjectId, command: PortCommandId, now: Instant) {
        self.read = Some((project, command));
        self.read_at = Some(now);
        self.stale = false;
    }

    pub fn read_failed(&mut self, command: PortCommandId) {
        if self.read.is_some_and(|(_, id)| id == command) {
            self.read = None;
            self.stale = true;
        }
    }

    pub fn apply(
        &mut self,
        command: PortCommandId,
        project: ProjectId,
        view: AssistantView,
    ) -> Vec<String> {
        if self.read != Some((project, command)) || self.project != Some(project) {
            return Vec::new();
        }
        self.read = None;
        let ended = view
            .work
            .iter()
            .filter(|now| !now.running)
            .filter(|now| {
                self.view
                    .work
                    .iter()
                    .any(|then| then.session == now.session && then.running)
            })
            .map(ended_line)
            .collect();
        let known = self.view.session;
        self.view = view;
        self.view.session = self.view.session.or(known);
        ended
    }

    pub fn load_sample(&mut self, view: AssistantView) {
        self.view = view;
        self.stale = false;
    }

    pub fn opened(&mut self, session: SessionId) {
        self.view.session = Some(session);
    }

    pub fn forget_session(&mut self) {
        self.view.session = None;
    }

    pub fn set_note(&mut self, text: String, now: f64) {
        self.note = Some(Note {
            text,
            until: now + NOTE_SECONDS,
        });
    }

    pub fn note(&self, now: f64) -> Option<&Note> {
        self.note.as_ref().filter(|note| note.until > now)
    }

    pub fn first_seen(&mut self, approval: ApprovalId) -> bool {
        let new = !self.announced.contains(&approval);
        if new {
            self.announced.push(approval);
        }
        new
    }

    pub fn keep_announced(&mut self, live: &[ApprovalId]) {
        self.announced.retain(|id| live.contains(id));
    }
}
