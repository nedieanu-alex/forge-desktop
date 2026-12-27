//! The wire of the brain: what the window and the catalogue ask, and what they get back.

use std::fmt;

use serde::{Deserialize, Serialize};

use crate::brain::{BrainScope, Change, Lesson, LessonId, LessonKind, LessonWhen, Outcome};
use crate::{ProjectId, SessionId};

/// The transcript event "started with these lessons" (session topic, [`GivenEvent`]).
pub const GIVEN_KIND: &str = "brain.given";
/// The transcript event "learned this lesson" (session topic, [`LearnedEvent`]).
pub const LEARNED_KIND: &str = "brain.learned";
/// A lesson or a switch changed (project topic, or the daemon topic for all of Forge).
pub const CHANGED_KIND: &str = "brain.changed";

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LessonDraft {
    pub kind: LessonKind,
    pub text: String,
    #[serde(default)]
    pub why: String,
    #[serde(default)]
    pub when: LessonWhen,
    #[serde(default)]
    pub commit: Option<String>,
    #[serde(default)]
    pub replaces: Option<LessonId>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case", tag = "op")]
pub enum BrainCall {
    /// Everything the Brain page shows for one scope; `project` gives the other count.
    Page {
        scope: BrainScope,
        #[serde(default)]
        project: Option<ProjectId>,
    },
    /// Lessons as they are now, for the chat's cards.
    Lessons {
        ids: Vec<LessonId>,
    },
    /// One project's lessons and those of all of Forge.
    Search {
        project: ProjectId,
        #[serde(default)]
        scope: Option<BrainScope>,
        #[serde(default)]
        query: Option<String>,
    },
    /// An agent's lesson, or with no agent calling the person's "Add a line".
    Learn {
        #[serde(default)]
        session: Option<SessionId>,
        scope: BrainScope,
        draft: LessonDraft,
    },
    Used {
        session: SessionId,
        ids: Vec<LessonId>,
        outcome: Outcome,
    },
    /// An agent's correction, or the person's edit.
    Correct {
        #[serde(default)]
        session: Option<SessionId>,
        id: LessonId,
        text: String,
        #[serde(default)]
        why: Option<String>,
    },
    Keep {
        id: LessonId,
    },
    Refuse {
        id: LessonId,
    },
    Switch {
        id: LessonId,
        on: bool,
    },
    Delete {
        id: LessonId,
    },
    DeleteAll {
        scope: BrainScope,
    },
    /// The learning switch of a project, or of Forge as a whole.
    Learning {
        scope: BrainScope,
        on: bool,
    },
    Export {
        scope: BrainScope,
    },
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LessonView {
    #[serde(flatten)]
    pub lesson: Lesson,
    /// The source session's title now, or as it was when it is gone.
    pub session_title: Option<String>,
    /// `helped + wrong`; the page shows helped out of this.
    pub reported: u32,
    /// Fresh and not yet reported on.
    pub new: bool,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct WeekTotals {
    pub given: u32,
    pub helped: u32,
}

/// Lessons not switched off, per side of the page; `waiting` of them need the person.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct BrainCounts {
    pub project: u32,
    pub forge: u32,
    pub project_waiting: u32,
    pub forge_waiting: u32,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BrainPage {
    pub scope: BrainScope,
    /// This scope's own switch.
    pub learning: bool,
    /// The switch of Forge as a whole; off, no project learns.
    pub forge_learning: bool,
    /// Every lesson of the scope, waiting ones first, then oldest first.
    pub lessons: Vec<LessonView>,
    /// Newest first.
    pub changes: Vec<Change>,
    pub week: WeekTotals,
    pub counts: BrainCounts,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case", tag = "why")]
pub enum BrainRefusal {
    NotFound { id: LessonId },
    Invalid { field: String, problem: String },
    Secret,
    NamesProject { name: String },
    LearningOff,
}

impl fmt::Display for BrainRefusal {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            BrainRefusal::NotFound { id } => write!(f, "no lesson #{} here", id.0),
            BrainRefusal::Invalid { field, problem } => write!(f, "`{field}` {problem}"),
            BrainRefusal::Secret => f.write_str("the text looks like it holds a password or key"),
            BrainRefusal::NamesProject { name } => write!(
                f,
                "a lesson for all of Forge holds no project's name or folder; it names “{name}”"
            ),
            BrainRefusal::LearningOff => f.write_str("learning is switched off here"),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct NotCounted {
    pub id: LessonId,
    pub why: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case", tag = "got")]
pub enum BrainReply {
    Page(Box<BrainPage>),
    Lessons {
        lessons: Vec<LessonView>,
    },
    Saved {
        lesson: Box<Lesson>,
        /// It said what an older one already says, which became stronger instead.
        strengthened: bool,
    },
    Reported {
        lessons: Vec<Lesson>,
        /// The reports that did not count, and why.
        #[serde(default)]
        not_counted: Vec<NotCounted>,
    },
    Changed {
        lesson: Box<Lesson>,
    },
    Deleted {
        count: u32,
    },
    Learning {
        scope: BrainScope,
        on: bool,
    },
    Markdown {
        text: String,
    },
    Refused(BrainRefusal),
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LessonCard {
    pub id: LessonId,
    pub scope: BrainScope,
    pub kind: LessonKind,
    pub text: String,
}

impl From<&Lesson> for LessonCard {
    fn from(lesson: &Lesson) -> Self {
        LessonCard {
            id: lesson.id,
            scope: lesson.scope,
            kind: lesson.kind,
            text: lesson.text.clone(),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct GivenEvent {
    pub session: SessionId,
    pub turn: u32,
    pub lessons: Vec<LessonCard>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LearnedEvent {
    pub session: SessionId,
    pub turn: u32,
    pub lesson: LessonCard,
    pub why: String,
    /// It waits for the person.
    pub waiting: bool,
}
