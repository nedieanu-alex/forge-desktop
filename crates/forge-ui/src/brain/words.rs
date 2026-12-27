//! What the Brain page says about lessons and changes.

use forge_core::brain::{
    Author, BrainScope, Change, ChangeKind, LessonKind, LessonState, REPLACED_BY, RESTORED,
    TEXT_BYTES, WHY_BYTES, WaitReason,
};
use forge_core::ipc_brain::{BrainPage, BrainRefusal, LessonView, WeekTotals};

/// A refusal as a sentence for the person: the daemon's words without the field name.
pub fn refusal(refusal: &BrainRefusal) -> String {
    match refusal {
        BrainRefusal::Invalid { problem, .. } => sentence(problem),
        other => sentence(&other.to_string()),
    }
}

pub fn sentence(said: &str) -> String {
    let said = said.trim_end_matches('.');
    let mut rest = said.chars();
    match rest.next() {
        Some(first) => format!("{}{}.", first.to_uppercase(), rest.as_str()),
        None => String::new(),
    }
}

/// The kind as the short label of a waiting card and of the left panel.
pub fn kind_short(kind: LessonKind) -> &'static str {
    match kind {
        LessonKind::Strength => "Agent strengths",
        other => kind_title(other),
    }
}

pub fn kind_title(kind: LessonKind) -> &'static str {
    match kind {
        LessonKind::Start => "Before you start",
        LessonKind::Trap => "Traps",
        LessonKind::Preference => "How you like it",
        LessonKind::Strength => "Which agent is good at what",
        LessonKind::Idea => "Ideas for Forge",
    }
}

/// The same kind named as one choice for a new lesson.
pub fn kind_choice(kind: LessonKind) -> &'static str {
    match kind {
        LessonKind::Trap => "Trap",
        LessonKind::Idea => "Idea for Forge",
        other => kind_title(other),
    }
}

pub fn ago(at_ms: i64, now_ms: i64) -> String {
    let minutes = (now_ms - at_ms).max(0) / 60_000;
    let hours = minutes / 60;
    let days = hours / 24;
    match (days, hours, minutes) {
        (0, 0, 0) => "just now".to_owned(),
        (0, 0, 1) => "1 minute ago".to_owned(),
        (0, 0, n) => format!("{n} minutes ago"),
        (0, 1, _) => "1 hour ago".to_owned(),
        (0, n, _) => format!("{n} hours ago"),
        (1, _, _) => "yesterday".to_owned(),
        (n, _, _) => format!("{n} days ago"),
    }
}

fn times(count: u32) -> String {
    match count {
        1 => "once".to_owned(),
        2 => "twice".to_owned(),
        n => format!("{n} times"),
    }
}

/// The right-hand word of a lesson row. "helped" counts only the uses that were reported.
pub fn use_count(view: &LessonView) -> String {
    let lesson = &view.lesson;
    if view.reported > 0 {
        format!("helped {} of {}", lesson.helped, view.reported)
    } else if lesson.kind == LessonKind::Idea {
        "an idea".to_owned()
    } else if lesson.given == 0 {
        "not used yet".to_owned()
    } else {
        format!("given {}", times(lesson.given))
    }
}

/// The quiet second line of a lesson row.
pub fn why_line(view: &LessonView) -> Option<String> {
    let lesson = &view.lesson;
    if !lesson.why.trim().is_empty() {
        return Some(lesson.why.clone());
    }
    if lesson.source.by == Author::Person {
        return Some("You wrote this".to_owned());
    }
    view.session_title
        .as_deref()
        .map(|title| format!("From \u{201c}{title}\u{201d}"))
}

/// Why a waiting lesson is offered, under its text.
pub fn waiting_reason(view: &LessonView) -> String {
    let lesson = &view.lesson;
    let reason = if lesson.waits == Some(WaitReason::OutsidePages) {
        "written after reading pages from outside".to_owned()
    } else if lesson.seen > 1 {
        match lesson.projects.len() {
            0 | 1 => format!("seen in {} tasks", lesson.seen),
            projects => format!("seen in {} tasks, {projects} projects", lesson.seen),
        }
    } else if let Some(title) = view.session_title.as_deref() {
        format!("from \u{201c}{title}\u{201d}")
    } else {
        "suggested".to_owned()
    };
    format!("{} \u{b7} {reason}", kind_short(lesson.kind))
}

pub fn waiting_count(count: usize) -> String {
    match count {
        1 => "1 suggestion. Nothing here is used until you keep it.".to_owned(),
        n => format!("{n} suggestions. Nothing here is used until you keep it."),
    }
}

/// Where a lesson came from, under its editor.
pub fn source_line(view: &LessonView, now_ms: i64) -> String {
    let lesson = &view.lesson;
    let mut parts = Vec::new();
    if let Some(title) = view.session_title.as_deref() {
        parts.push(format!("From \u{201c}{title}\u{201d}"));
    } else if lesson.source.by == Author::Person {
        parts.push("You wrote this".to_owned());
    }
    if let Some(commit) = lesson.source.commit.as_deref() {
        parts.push(format!("commit {}", commit.get(..7).unwrap_or(commit)));
    }
    parts.push(ago(lesson.created_ms, now_ms));
    parts.push(use_count(view));
    parts.join(" \u{b7} ")
}

/// The row of a lesson that another one took the place of.
pub fn replaced(change: &Change) -> bool {
    change.kind == ChangeKind::Dropped
        && change
            .detail
            .as_deref()
            .is_some_and(|detail| detail.starts_with(REPLACED_BY))
}

/// What a waiting lesson takes the place of, so Keep says all it does.
pub fn replaces_line(old: &str) -> String {
    format!("Replaces: \u{201c}{old}\u{201d}")
}

/// What the page says while nothing is given or saved here.
pub fn learning_off(page: &BrainPage) -> Option<&'static str> {
    let everywhere = !page.forge_learning || (page.scope == BrainScope::Forge && !page.learning);
    if everywhere {
        Some("Learning is off. Agents get no lessons and save none in any project.")
    } else if !page.learning {
        Some("Learning is off. Agents get no lessons and save none.")
    } else {
        None
    }
}

pub fn change_line(change: &Change) -> String {
    let text = &change.text;
    let detail = change.detail.as_deref();
    if replaced(change) {
        return format!("Replaced: \u{201c}{text}\u{201d}");
    }
    match change.kind {
        ChangeKind::Learned if detail == Some("learned again") => format!("Learned again: {text}"),
        ChangeKind::Learned => format!("Learned: {text}"),
        ChangeKind::Helped => format!("Helped again: {text}"),
        ChangeKind::Corrected => format!("Corrected: {text}"),
        ChangeKind::Edited => format!("Changed by you: {text}"),
        ChangeKind::Dropped => match detail {
            Some("wrong twice") => format!("Dropped after two wrong uses: \u{201c}{text}\u{201d}"),
            Some("refused") => format!("Not kept: \u{201c}{text}\u{201d}"),
            _ => format!("Switched off: \u{201c}{text}\u{201d}"),
        },
        ChangeKind::Asleep => format!("Asleep: {text}"),
        ChangeKind::Kept if detail == Some("a task matched it") => format!("Awake again: {text}"),
        ChangeKind::Kept if detail == Some(RESTORED) => format!("Back again: {text}"),
        ChangeKind::Kept => format!("Kept: {text}"),
    }
}

pub fn change_meta(change: &Change, now_ms: i64) -> String {
    let when = ago(change.at_ms, now_ms);
    match change.title.as_deref() {
        Some(title) => format!("{when} \u{b7} {title}"),
        None => when,
    }
}

/// A learned change can be taken back while its lesson still says what the row says.
pub fn can_undo(change: &Change, lessons: &[LessonView]) -> bool {
    change.kind == ChangeKind::Learned
        && change.detail.as_deref() != Some("learned again")
        // A waiting lesson is answered with Keep or Not this.
        && lessons.iter().any(|view| {
            view.lesson.id == change.lesson
                && view.lesson.text == change.text
                && matches!(view.lesson.state, LessonState::Active | LessonState::Asleep)
        })
}

pub fn week_line(week: &WeekTotals) -> String {
    let count = |n: u32| match n {
        1 => "1 time".to_owned(),
        n => format!("{n} times"),
    };
    format!("Given {}, helped {}", count(week.given), count(week.helped))
}

/// Why a draft cannot be saved as it is.
pub fn draft_problem(text: &str, why: &str) -> Option<&'static str> {
    if text.trim().is_empty() {
        Some("Write the lesson first.")
    } else if text.trim().len() > TEXT_BYTES {
        Some("Too long. Keep the lesson to one or two short sentences.")
    } else if why.trim().len() > WHY_BYTES {
        Some("Too long. Keep the reason short.")
    } else {
        None
    }
}

pub fn export_name(project: Option<&str>) -> String {
    let slug: String = project
        .unwrap_or("all-of-forge")
        .chars()
        .map(|c| {
            if c.is_alphanumeric() || matches!(c, '-' | '_' | '.') {
                c
            } else {
                '-'
            }
        })
        .collect();
    format!("brain-{slug}.md")
}

pub fn lessons_of(count: usize) -> String {
    match count {
        1 => "1 lesson".to_owned(),
        n => format!("{n} lessons"),
    }
}
