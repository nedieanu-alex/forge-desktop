use std::time::{Duration, Instant};

use forge_core::alone::{Alone, AloneReport};
use forge_core::engine::TurnEnd;
use forge_core::ipc_session::{AssistantDay, AssistantView, AssistantWork};
use forge_core::{ProjectId, SessionId};

use crate::agent::PortCommandId;
use crate::transcript::VirtualList;

pub mod card_words;
pub mod menu;
pub mod open;
pub mod pages;
pub mod setup;
pub mod shape;
pub mod talk;
pub mod talk_view;
pub mod view;
pub mod voice;
pub mod voices;

pub use open::LogoPresses;
pub use shape::{Mood, MoodFacts, mood, next_frame};
pub use talk::Conversation;
pub use voice::{SpeakerMaker, TalkMaker, Voice, VoicePrefs};

pub const TITLE: &str = "What should I do?";
pub const HINT: &str = "Ask or tell me what to do";
pub const WORK_TITLE: &str = "Started for you";
pub const SHOW_CHAT: &str = "Show chat";
pub const HIDE_CHAT: &str = "Hide chat";
pub const WHOLE_CHAT: &str = "Whole chat";
pub const LAST_ANSWER: &str = "Last answer";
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
    open: Option<ProjectId>,
    read: Option<PortCommandId>,
    read_at: Option<Instant>,
    stale: bool,
    wanted: bool,
    note: Option<Note>,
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
            open: None,
            read: None,
            read_at: None,
            stale: true,
            wanted: false,
            note: None,
            opened_at: None,
        }
    }
}

impl AssistantState {
    pub fn session(&self) -> Option<SessionId> {
        self.view.session
    }

    pub fn open_project(&self) -> ProjectId {
        self.open.unwrap_or(ProjectId(0))
    }

    pub fn days(&self) -> &[AssistantDay] {
        &self.view.days
    }

    pub fn alone(&self) -> Option<&Alone> {
        self.view.alone.as_deref()
    }

    pub fn report(&self) -> Option<&AloneReport> {
        self.view.report.as_deref()
    }

    pub fn seen_report(&mut self) {
        self.view.report = None;
    }

    pub fn utc_offset_ms(&self) -> i64 {
        self.view.utc_offset_ms
    }

    pub fn chats(&self) -> &[SessionId] {
        &self.view.chats
    }

    pub fn loaded(&self) -> bool {
        !self.stale && self.read.is_none()
    }

    pub fn work(&self) -> &[AssistantWork] {
        &self.view.work
    }

    pub fn follow(&mut self, open: Option<ProjectId>) {
        if self.open != open {
            self.open = open;
            self.want();
        }
    }

    pub fn want(&mut self) {
        self.read_at = None;
        self.stale = true;
        self.wanted = true;
    }

    pub fn wanted(&self) -> bool {
        self.wanted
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

    pub fn track_read(&mut self, command: PortCommandId, now: Instant) {
        self.read = Some(command);
        self.read_at = Some(now);
        self.stale = false;
        self.wanted = false;
    }

    pub fn read_failed(&mut self, command: PortCommandId) {
        if self.read == Some(command) {
            self.read = None;
            self.stale = true;
        }
    }

    pub fn apply(&mut self, command: PortCommandId, view: AssistantView) -> Vec<String> {
        if self.read != Some(command) {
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
        let past = |known: &SessionId| self.view.days.iter().any(|day| day.session == *known);
        self.view.session = self.view.session.or(known.filter(|known| !past(known)));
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
}
