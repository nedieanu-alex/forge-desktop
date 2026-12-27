//! The brain in the daemon: who may write where, what a turn is given, what a turn showed,
//! and the calls behind the Brain page and the catalogue.

use std::collections::{HashMap, HashSet};
use std::sync::Arc;

use forge_core::agent::SessionRow;
use forge_core::brain::{
    Author, BrainScope, COMMIT_CHARS, Change, ChangeKind, ENGINE_CHARS, FILE_CHARS, FILES_MAX,
    FIRST_LESSONS, LATER_LESSONS, LEARNED_PER_TURN, LESSONS_PER_SCOPE, Lesson, LessonId,
    LessonSource, LessonState, LessonWhen, NEW_FOR_MS, Outcome, REPLACED_BY, RESTORED, TEXT_BYTES,
    Task, WEEK_MS, WHY_BYTES, WORD_CHARS, WORDS_MAX, WaitReason,
};
use forge_core::engine::{EngineEvent, TurnEnd};
use forge_core::ipc::{IpcError, Reply, Request};
use forge_core::ipc_brain::{
    BrainCall, BrainCounts, BrainPage, BrainRefusal, BrainReply, CHANGED_KIND, GIVEN_KIND,
    GivenEvent, LEARNED_KIND, LearnedEvent, LessonCard, LessonDraft, LessonView, NotCounted,
    WeekTotals,
};
use forge_core::ipc_pc::PcCall;
use forge_core::ipc_session::SessionCall;
use forge_core::ipc_term::{TermId, TermReply, TermRequest};
use forge_core::surface::plugins::redact_secrets;
use forge_core::{NewEvent, ProjectId, SessionId, Topic, UnixMs, now_ms};
use forge_store::{Store, StoreError};

use crate::hub::{EventHub, blocking};
use crate::server::{Shared, store_error};

const CHANGES_SHOWN: usize = 30;
const SEARCH_SHOWN: usize = 40;
const VERIFY_LOOKED_AT: usize = 20;
/// Forge's own name is no project's secret, even where a project carries it.
const OWN_NAME: &str = "forge";

const MOMENT_REWOUND: &str = "Brain: the user rewound the files. If that taught something, \
save it with brain.learn.";
const MOMENT_FOLLOW_UP: &str = "Brain: this follows work you had finished. If that work taught \
something, save it with brain.learn.";
const MOMENT_CHECK: &str = "Brain: a check failed and then passed last turn. If that taught \
something, save it with brain.learn.";
const MOMENT_COMMAND: &str = "Brain: a command failed twice and then worked last turn. If that \
taught something, save it with brain.learn.";

fn learning_key(scope: BrainScope) -> String {
    format!("brain.learning.{}", scope.project().map_or(0, |p| p.0))
}

fn context_key(session: SessionId) -> String {
    format!("brain.context.{}", session.0)
}

fn outside_key(session: SessionId) -> String {
    format!("brain.outside.{}", session.0)
}

fn moment_key(session: SessionId) -> String {
    format!("brain.moment.{}", session.0)
}

fn kept_turn(store: &dyn Store, key: &str) -> Result<Option<u32>, StoreError> {
    Ok(store.kv_get(key)?.and_then(|value| value.parse().ok()))
}

/// The scope's own switch.
fn switched_on(store: &dyn Store, scope: BrainScope) -> Result<bool, StoreError> {
    Ok(store.kv_get(&learning_key(scope))?.as_deref() != Some("off"))
}

/// Whether anything is learned there: Forge's switch and the scope's.
fn learning(store: &dyn Store, scope: BrainScope) -> Result<bool, StoreError> {
    Ok(switched_on(store, BrainScope::Forge)? && switched_on(store, scope)?)
}

/// A head learns for, and from, its lead's project, and the assistant the one the person has
/// open: nobody sees the project his own chats live in.
fn project_of(store: &dyn Store, session: SessionId) -> Result<ProjectId, StoreError> {
    let owner = store
        .head_by_session(session)?
        .map_or(session, |head| head.lead);
    let own = store.session_row(owner)?.session.project;
    if crate::assistant_wire::home(store)? != Some(own) {
        return Ok(own);
    }
    Ok(crate::assistant_wire::open_project(store)?.map_or(own, |open| open.id))
}

fn context_start(store: &dyn Store, session: SessionId) -> Result<u32, StoreError> {
    let marked = kept_turn(store, &context_key(session))?.unwrap_or(0);
    Ok(store.context_epoch(session)?.max(marked))
}

/// The mark stays with the chat: a new conversation may be seeded from the old one.
fn read_outside(store: &dyn Store, session: SessionId) -> Result<bool, StoreError> {
    Ok(store.kv_get(&outside_key(session))?.is_some())
}

/// Mark a chat, and for a head its lead, which reads what the head found.
fn mark(store: &dyn Store, session: SessionId) -> Result<(), StoreError> {
    store.kv_set(&outside_key(session), "1")?;
    if let Some(head) = store.head_by_session(session)? {
        store.kv_set(&outside_key(head.lead), "1")?;
    }
    Ok(())
}

/// Its own conversation, or for a head the lead's that briefed it.
fn tainted(store: &dyn Store, session: SessionId) -> Result<bool, StoreError> {
    if read_outside(store, session)? {
        return Ok(true);
    }
    match store.head_by_session(session)? {
        Some(head) => read_outside(store, head.lead),
        None => Ok(false),
    }
}

/// Notes or a message go from one chat to another, and the mark with them.
pub(crate) fn carry(store: &dyn Store, from: SessionId, to: SessionId) -> Result<(), StoreError> {
    if from != to && tainted(store, from)? {
        mark(store, to)?;
    }
    Ok(())
}

fn terminal_key(terminal: TermId) -> String {
    format!("brain.terminal.{}", terminal.0)
}

/// What an agent's call through the catalogue brings into its chat, or takes to another.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Reach {
    Nothing,
    Outside,
    /// A command typed into this terminal, fetching from outside or not.
    Typed(TermId, bool),
    /// A new terminal; `true` when its command fetches from outside.
    Opened(bool),
    Output(TermId),
    Transcript(SessionId),
    Message(SessionId),
}

pub(crate) fn reach_of(request: &Request) -> Reach {
    let fetches = forge_core::brain::command_reads_outside;
    match request {
        Request::Term { request } => match request {
            TermRequest::Open { spec } => {
                Reach::Opened(spec.command.as_deref().is_some_and(fetches))
            }
            TermRequest::Input { terminal, data } => Reach::Typed(
                *terminal,
                fetches(&String::from_utf8_lossy(data.as_slice())),
            ),
            TermRequest::Snapshot { terminal } => Reach::Output(*terminal),
            _ => Reach::Nothing,
        },
        Request::Pc {
            call: PcCall::Read { .. },
        } => Reach::Outside,
        Request::Session {
            call: SessionCall::Transcript { session, .. },
        } => Reach::Transcript(*session),
        Request::StartTurn(start) => Reach::Message(start.session),
        Request::Session {
            call:
                SessionCall::QuestionAnswer { session, .. }
                | SessionCall::GoalSet { session, .. }
                | SessionCall::Compact {
                    session,
                    then: Some(_),
                    ..
                },
        } => Reach::Message(*session),
        _ => Reach::Nothing,
    }
}

/// Keep what a call did, `actor` being the chat that made it.
pub(crate) fn reached(
    store: &dyn Store,
    actor: SessionId,
    reach: Reach,
    reply: Option<&Reply>,
) -> Result<(), StoreError> {
    match reach {
        Reach::Nothing => Ok(()),
        Reach::Outside => mark(store, actor),
        Reach::Message(to) => carry(store, actor, to),
        Reach::Transcript(of) => carry(store, of, actor),
        Reach::Typed(terminal, fetches) => {
            if !fetches {
                return Ok(());
            }
            store.kv_set(&terminal_key(terminal), "1")?;
            mark(store, actor)
        }
        Reach::Opened(fetches) => {
            if let Some(Reply::Term {
                reply: TermReply::Opened { terminal },
            }) = reply
            {
                store.kv_set(&terminal_key(terminal.id), if fetches { "1" } else { "" })?;
            }
            if fetches {
                mark(store, actor)?;
            }
            Ok(())
        }
        Reach::Output(terminal) => {
            if store.kv_get(&terminal_key(terminal))?.as_deref() == Some("1") {
                mark(store, actor)?;
            }
            Ok(())
        }
    }
}

fn last_turn(store: &dyn Store, session: SessionId) -> Result<u32, StoreError> {
    Ok(store.turns(session)?.iter().map(|t| t.n).max().unwrap_or(0))
}

fn change(
    store: &dyn Store,
    lesson: &Lesson,
    kind: ChangeKind,
    detail: Option<String>,
    by: Author,
    session: Option<SessionId>,
    at_ms: UnixMs,
) -> Result<(), StoreError> {
    let title = match session {
        Some(session) => title_of(store, session)?,
        None => None,
    };
    store.brain_log(&Change {
        id: 0,
        lesson: lesson.id,
        scope: lesson.scope,
        kind,
        text: lesson.text.clone(),
        detail,
        by,
        session,
        title,
        at_ms,
    })
}

fn row_of(store: &dyn Store, session: SessionId) -> Result<Option<SessionRow>, StoreError> {
    match store.session_row(session) {
        Ok(row) => Ok(Some(row)),
        Err(StoreError::NotFound(_)) => Ok(None),
        Err(err) => Err(err),
    }
}

fn title_of(store: &dyn Store, session: SessionId) -> Result<Option<String>, StoreError> {
    Ok(row_of(store, session)?.map(|row| row.session.title))
}

/// The scope's lessons, with those nothing gave for a long time put to sleep.
fn settled(store: &dyn Store, scope: BrainScope, now: UnixMs) -> Result<Vec<Lesson>, StoreError> {
    let mut lessons = store.brain_lessons(scope)?;
    if !learning(store, scope)? {
        return Ok(lessons);
    }
    for lesson in &mut lessons {
        if lesson.sleeps(now) {
            lesson.state = LessonState::Asleep;
            store.brain_update(lesson)?;
            change(
                store,
                lesson,
                ChangeKind::Asleep,
                None,
                Author::Forge,
                None,
                now,
            )?;
        }
    }
    Ok(lessons)
}

/// What a turn is about to start with.
pub(crate) struct Starting<'a> {
    pub session: SessionId,
    pub prompt: &'a str,
    pub engine: &'a str,
    /// The engine starts a new conversation.
    pub fresh: bool,
    pub is_head: bool,
    pub rewound: bool,
    /// The turn has Forge's tools, so it can save and report.
    pub tools: bool,
}

#[derive(Debug, Default)]
pub(crate) struct Offer {
    pub learning: bool,
    pub block: Option<String>,
    pub moment: Option<&'static str>,
    lessons: Vec<Lesson>,
}

fn moment(
    store: &dyn Store,
    start: &Starting<'_>,
    lessons: &[Lesson],
) -> Result<Option<&'static str>, StoreError> {
    let session = start.session;
    let turns = store.turns(session)?;
    let Some(last) = turns.last() else {
        return Ok(None);
    };
    let project = project_of(store, session)?;
    let saved = lessons
        .iter()
        .any(|lesson| lesson.source.session == Some(session) && lesson.source.turn >= Some(last.n));
    if saved {
        return Ok(None);
    }
    if start.rewound {
        return Ok(Some(MOMENT_REWOUND));
    }
    if start.is_head && matches!(last.outcome, Some(TurnEnd::Completed { .. })) {
        return Ok(Some(MOMENT_FOLLOW_UP));
    }
    let runs: Vec<_> = store
        .verify_runs(project, VERIFY_LOOKED_AT)?
        .into_iter()
        .filter(|run| run.session == Some(session) && run.finished_ms.is_some())
        .take(2)
        .collect();
    if let [newest, before] = runs.as_slice()
        && newest.failed == Some(0)
        && before.failed.is_some_and(|failed| failed > 0)
        && newest.finished_ms >= Some(last.started_ms)
    {
        return Ok(Some(MOMENT_CHECK));
    }
    Ok((kept_turn(store, &moment_key(session))? == Some(last.n)).then_some(MOMENT_COMMAND))
}

/// Pick the lessons and the moment for a turn about to start; `given` records them once it has.
pub(crate) fn offer(store: &dyn Store, start: &Starting<'_>) -> Result<Offer, StoreError> {
    let session = start.session;
    let next = last_turn(store, session)?.saturating_add(1);
    let project = project_of(store, session)?;
    if !learning(store, BrainScope::Project(project))? {
        return Ok(Offer::default());
    }
    if start.fresh {
        store.kv_set(&context_key(session), &next.to_string())?;
    }
    let from = context_start(store, session)?;
    let now = now_ms();
    let mut lessons = settled(store, BrainScope::Project(project), now)?;
    lessons.extend(settled(store, BrainScope::Forge, now)?);
    let given: HashSet<LessonId> = store.brain_given(session, from)?.into_iter().collect();
    let max = if next <= from.max(1) {
        FIRST_LESSONS
    } else {
        LATER_LESSONS
    };
    let files = store
        .ledger(session)?
        .and_then(|(_, doc, _)| serde_json::from_str::<forge_core::ledger::Ledger>(&doc).ok())
        .map(|ledger| ledger.files)
        .unwrap_or_default();
    // A new head's prompt is mostly Forge's own words about heads; its brief is the task.
    let brief = match store.head_by_session(session)? {
        Some(head) if next == 1 => head.task,
        _ => None,
    };
    let text = brief.as_deref().unwrap_or(start.prompt);
    let task = Task::new(text, &files, start.engine);
    let ranked = forge_core::brain::rank(&lessons, &task, &given);
    let (block, held) = match forge_core::brain::block(&ranked, max, start.tools) {
        Some((block, held)) => (Some(block), held.into_iter().cloned().collect()),
        None => (None, Vec::new()),
    };
    let moment = if start.tools {
        moment(store, start, &lessons)?
    } else {
        None
    };
    Ok(Offer {
        learning: true,
        block,
        moment,
        lessons: held,
    })
}

/// Count the lessons as given to turn `turn`, and the event the chat shows them by.
pub(crate) fn given(
    store: &dyn Store,
    session: SessionId,
    turn: u32,
    offer: &Offer,
) -> Result<Option<NewEvent>, StoreError> {
    if offer.lessons.is_empty() {
        return Ok(None);
    }
    let now = now_ms();
    for lesson in &offer.lessons {
        if lesson.state == LessonState::Asleep {
            let mut woken = lesson.clone();
            woken.state = LessonState::Active;
            woken.used_ms = now;
            store.brain_update(&woken)?;
            let why = Some("a task matched it".to_owned());
            change(
                store,
                &woken,
                ChangeKind::Kept,
                why,
                Author::Forge,
                Some(session),
                now,
            )?;
        }
    }
    let ids: Vec<LessonId> = offer.lessons.iter().map(|l| l.id).collect();
    store.brain_give(session, turn, &ids, now)?;
    let event = GivenEvent {
        session,
        turn,
        lessons: offer.lessons.iter().map(LessonCard::from).collect(),
    };
    Ok(Some(NewEvent {
        topic: Topic::session(session),
        kind: GIVEN_KIND.to_owned(),
        payload: serde_json::to_value(event).unwrap_or(serde_json::Value::Null),
    }))
}

/// Watches one turn's tool calls for a page read from outside and a command that took
/// three tries.
#[derive(Default)]
pub(crate) struct Watch {
    running: HashMap<String, String>,
    failed: HashMap<String, u32>,
    outside: bool,
    retried: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Noticed {
    Outside,
    Retried,
}

impl Watch {
    pub(crate) fn feed(&mut self, event: &EngineEvent, loose: bool) -> Option<Noticed> {
        match event {
            EngineEvent::ToolCallStarted {
                id,
                name,
                input_summary,
            } => {
                let input = input_summary.as_str();
                if let Some(command) = forge_core::brain::command_line(name, input) {
                    self.running.insert(id.clone(), command);
                }
                if !self.outside && forge_core::brain::reads_outside(name, input, loose) {
                    self.outside = true;
                    return Some(Noticed::Outside);
                }
            }
            EngineEvent::ToolCallEnded { id, is_error, .. } => {
                let command = self.running.remove(id)?;
                if *is_error {
                    *self.failed.entry(command).or_insert(0) += 1;
                } else if self.failed.remove(&command).is_some_and(|times| times >= 2)
                    && !self.retried
                {
                    self.retried = true;
                    return Some(Noticed::Retried);
                }
            }
            _ => {}
        }
        None
    }
}

/// Keep what a turn showed. The outside mark is kept even with learning off, so that
/// switching it on later does not trust that conversation.
pub(crate) fn noticed(
    store: &dyn Store,
    session: SessionId,
    turn: u32,
    what: Noticed,
) -> Result<(), StoreError> {
    match what {
        Noticed::Outside => mark(store, session),
        Noticed::Retried => {
            let project = project_of(store, session)?;
            if !learning(store, BrainScope::Project(project))? {
                return Ok(());
            }
            store.kv_set(&moment_key(session), &turn.to_string())
        }
    }
}

enum Stop {
    Refused(BrainRefusal),
    Store(StoreError),
}

impl From<StoreError> for Stop {
    fn from(err: StoreError) -> Self {
        Stop::Store(err)
    }
}

impl From<BrainRefusal> for Stop {
    fn from(why: BrainRefusal) -> Self {
        Stop::Refused(why)
    }
}

/// Who asks: an agent is held to its own project and all of Forge.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Asker {
    Person,
    /// A workflow step: no session of its own, and nothing it writes is trusted.
    Step,
    Agent {
        session: SessionId,
        project: ProjectId,
        everywhere: bool,
    },
}

impl Asker {
    fn author(self) -> Author {
        match self {
            Asker::Person => Author::Person,
            Asker::Step | Asker::Agent { .. } => Author::Agent,
        }
    }

    fn session(self) -> Option<SessionId> {
        match self {
            Asker::Agent { session, .. } => Some(session),
            Asker::Person | Asker::Step => None,
        }
    }

    fn may_see(self, scope: BrainScope) -> bool {
        match (self, scope) {
            (Asker::Person, _) | (_, BrainScope::Forge) => true,
            (Asker::Step, BrainScope::Project(_)) => false,
            (
                Asker::Agent {
                    project,
                    everywhere,
                    ..
                },
                BrainScope::Project(asked),
            ) => everywhere || asked == project,
        }
    }
}

struct Call<'a> {
    store: &'a dyn Store,
    asker: Asker,
    events: Vec<NewEvent>,
    now: UnixMs,
    /// The call is the one-lesson switch, which answers no waiting lesson.
    switching: bool,
}

fn one_spaced(text: &str) -> String {
    text.split_whitespace().collect::<Vec<_>>().join(" ")
}

fn invalid(field: &str, problem: impl Into<String>) -> BrainRefusal {
    BrainRefusal::Invalid {
        field: field.to_owned(),
        problem: problem.into(),
    }
}

fn within(field: &str, text: &str, bytes: usize) -> Result<(), BrainRefusal> {
    if text.len() > bytes {
        return Err(invalid(field, format!("is longer than {bytes} bytes")));
    }
    Ok(())
}

fn some_of(
    field: &str,
    items: &[String],
    max: usize,
    chars: usize,
) -> Result<Vec<String>, BrainRefusal> {
    let items: Vec<String> = items
        .iter()
        .map(|item| one_spaced(item))
        .filter(|item| !item.is_empty())
        .collect();
    if items.len() > max || items.iter().any(|item| item.chars().count() > chars) {
        return Err(invalid(
            field,
            format!("takes {max} items of {chars} characters"),
        ));
    }
    Ok(items)
}

fn checked(draft: &LessonDraft) -> Result<LessonDraft, BrainRefusal> {
    let text = one_spaced(&draft.text);
    if text.is_empty() {
        return Err(invalid("text", "says nothing"));
    }
    within("text", &text, TEXT_BYTES)?;
    let why = one_spaced(&draft.why);
    within("why", &why, WHY_BYTES)?;
    let trimmed = |value: &Option<String>| {
        value
            .as_deref()
            .map(one_spaced)
            .filter(|value| !value.is_empty())
    };
    let engine = trimmed(&draft.when.engine);
    if engine
        .as_ref()
        .is_some_and(|e| e.chars().count() > ENGINE_CHARS)
    {
        return Err(invalid("engine", "is too long"));
    }
    let commit = trimmed(&draft.commit);
    if commit
        .as_ref()
        .is_some_and(|c| c.chars().count() > COMMIT_CHARS)
    {
        return Err(invalid("commit", "is too long"));
    }
    let when = LessonWhen {
        words: some_of("words", &draft.when.words, WORDS_MAX, WORD_CHARS)?,
        files: some_of("files", &draft.when.files, FILES_MAX, FILE_CHARS)?,
        engine,
    };
    Ok(LessonDraft {
        kind: draft.kind,
        text,
        why,
        when,
        commit,
        replaces: draft.replaces,
    })
}

fn all_words(draft: &LessonDraft) -> Vec<&str> {
    let mut all = vec![draft.text.as_str(), draft.why.as_str()];
    all.extend(draft.when.words.iter().map(String::as_str));
    all.extend(draft.when.files.iter().map(String::as_str));
    all.extend(draft.when.engine.as_deref());
    all
}

fn unanswered() -> BrainRefusal {
    invalid("id", "waits for an answer: keep or refuse it first")
}

fn holds_word(text: &str, word: &str) -> bool {
    text.match_indices(word).any(|(at, _)| {
        let edge = |c: Option<char>| c.is_none_or(|c| !c.is_alphanumeric());
        edge(text[..at].chars().next_back()) && edge(text[at + word.len()..].chars().next())
    })
}

impl Call<'_> {
    fn no_project_named(&self, draft: &LessonDraft) -> Result<(), Stop> {
        let home = crate::assistant_wire::home(self.store)?;
        let text = all_words(draft)
            .join("\n")
            .to_lowercase()
            .replace('\\', "/");
        for project in self.store.projects()? {
            if Some(project.id) == home {
                continue;
            }
            let folder = project
                .root
                .to_string_lossy()
                .to_lowercase()
                .replace('\\', "/");
            let last = project
                .root
                .file_name()
                .map(|name| name.to_string_lossy().into_owned())
                .unwrap_or_default();
            let named = [project.name.clone(), last].into_iter().find(|name| {
                let name = name.to_lowercase();
                name.len() > 1 && name != OWN_NAME && holds_word(&text, &name)
            });
            let path = (folder.len() > 3 && text.contains(&folder))
                .then(|| project.root.display().to_string());
            if let Some(name) = named.or(path) {
                return Err(BrainRefusal::NamesProject { name }.into());
            }
        }
        Ok(())
    }

    /// The lesson, when this caller may see it.
    fn lesson(&self, id: LessonId) -> Result<Lesson, Stop> {
        self.store
            .brain_lesson(id)?
            .filter(|lesson| self.asker.may_see(lesson.scope))
            .ok_or_else(|| BrainRefusal::NotFound { id }.into())
    }

    fn learns_in(&self, scope: BrainScope) -> Result<(), Stop> {
        let scope = match self.asker {
            Asker::Person => return Ok(()),
            Asker::Step => scope,
            Asker::Agent { project, .. } => match scope {
                BrainScope::Forge => BrainScope::Project(project),
                own => own,
            },
        };
        if !learning(self.store, scope)? {
            return Err(BrainRefusal::LearningOff.into());
        }
        Ok(())
    }

    fn waits(&self, scope: BrainScope) -> Result<Option<WaitReason>, Stop> {
        Ok(match self.asker {
            Asker::Person => None,
            Asker::Agent { session, .. } if tainted(self.store, session)? => {
                Some(WaitReason::OutsidePages)
            }
            Asker::Step => Some(WaitReason::Suggestion),
            Asker::Agent { .. } => (scope == BrainScope::Forge).then_some(WaitReason::Suggestion),
        })
    }

    fn changed(&mut self, scope: BrainScope, id: Option<LessonId>) {
        self.events.push(NewEvent {
            topic: scope.project().map_or_else(Topic::daemon, Topic::project),
            kind: CHANGED_KIND.to_owned(),
            payload: serde_json::json!({ "scope": scope, "id": id.map(|id| id.0) }),
        });
    }

    fn record(
        &mut self,
        lesson: &Lesson,
        kind: ChangeKind,
        detail: Option<String>,
    ) -> Result<(), Stop> {
        change(
            self.store,
            lesson,
            kind,
            detail,
            self.asker.author(),
            self.asker.session(),
            self.now,
        )?;
        self.changed(lesson.scope, Some(lesson.id));
        Ok(())
    }

    /// Switch off the lesson `by` takes the place of.
    fn replace(&mut self, by: &Lesson) -> Result<(), Stop> {
        let Some(old) = by.replaces else {
            return Ok(());
        };
        // One that is off already stays as whoever switched it off left it.
        if let Some(mut old) = self.store.brain_lesson(old)?
            && old.state != LessonState::Off
        {
            old.state = LessonState::Off;
            old.updated_ms = self.now;
            self.store.brain_update(&old)?;
            let detail = format!("{REPLACED_BY}{}", by.id.0);
            self.record(&old, ChangeKind::Dropped, Some(detail))?;
        }
        Ok(())
    }

    /// Bring back the lesson `gone` switched off, unless `gone` was replaced itself. One
    /// that was still waiting for the person waits again.
    fn restore(&mut self, gone: &Lesson) -> Result<(), Stop> {
        let Some(old) = gone.replaces else {
            return Ok(());
        };
        let Some(mut old) = self.store.brain_lesson(old)? else {
            return Ok(());
        };
        if old.state != LessonState::Off {
            return Ok(());
        }
        let log = self.store.brain_changes(old.scope, usize::from(u16::MAX))?;
        let last = |id: LessonId| {
            log.iter()
                .find(|change| change.lesson == id)
                .and_then(|change| change.detail.as_deref())
        };
        let by_gone = format!("{REPLACED_BY}{}", gone.id.0);
        if last(old.id) != Some(by_gone.as_str())
            || last(gone.id).is_some_and(|detail| detail.starts_with(REPLACED_BY))
        {
            return Ok(());
        }
        old.state = if old.waits.is_some() {
            LessonState::Waiting
        } else {
            LessonState::Active
        };
        old.updated_ms = self.now;
        old.used_ms = self.now;
        self.store.brain_update(&old)?;
        self.record(&old, ChangeKind::Kept, Some(RESTORED.to_owned()))
    }

    /// The person is held to no count.
    fn has_room(&self, lesson: &Lesson) -> Result<(), Stop> {
        if self.asker == Asker::Person {
            return Ok(());
        }
        let held = self.store.brain_lessons(lesson.scope)?;
        if held.len() >= LESSONS_PER_SCOPE {
            return Err(invalid(
                "text",
                format!(
                    "cannot be kept: this brain holds {LESSONS_PER_SCOPE} lessons; delete some \
                     with brain.delete or on the Brain page first"
                ),
            )
            .into());
        }
        let Some(session) = self.asker.session() else {
            return Ok(());
        };
        let mut learned = 0;
        let project = BrainScope::Project(project_of(self.store, session)?);
        for scope in [project, BrainScope::Forge] {
            learned += self
                .store
                .brain_lessons(scope)?
                .iter()
                .filter(|held| {
                    held.source.session == Some(session) && held.source.turn == lesson.source.turn
                })
                .count();
        }
        if learned >= LEARNED_PER_TURN {
            return Err(invalid(
                "text",
                format!(
                    "is one too many: {LEARNED_PER_TURN} lessons a turn; keep the most useful, \
                     or save this one in a later turn"
                ),
            )
            .into());
        }
        Ok(())
    }

    fn insert(&mut self, mut lesson: Lesson) -> Result<Lesson, Stop> {
        self.has_room(&lesson)?;
        lesson.id = self.store.brain_insert(&lesson)?;
        if lesson.state == LessonState::Active {
            self.replace(&lesson)?;
        }
        self.record(&lesson, ChangeKind::Learned, None)?;
        if let Some(session) = lesson.source.session {
            let event = LearnedEvent {
                session,
                turn: lesson.source.turn.unwrap_or(0),
                lesson: LessonCard::from(&lesson),
                why: lesson.why.clone(),
                waiting: lesson.state == LessonState::Waiting,
            };
            self.events.push(NewEvent {
                topic: Topic::session(session),
                kind: LEARNED_KIND.to_owned(),
                payload: serde_json::to_value(event).unwrap_or(serde_json::Value::Null),
            });
        }
        Ok(lesson)
    }

    fn learn(
        &mut self,
        named: Option<SessionId>,
        scope: BrainScope,
        draft: &LessonDraft,
    ) -> Result<BrainReply, Stop> {
        let scope = match (self.asker, scope) {
            (Asker::Agent { project, .. }, BrainScope::Project(_)) => BrainScope::Project(project),
            (Asker::Step, BrainScope::Project(_)) => {
                return Err(invalid("scope", "is only all of Forge for a workflow step").into());
            }
            (_, scope) => scope,
        };
        if scope.project().is_some() && scope.project() == crate::assistant_wire::home(self.store)?
        {
            return Err(invalid(
                "scope",
                "needs a project open in the window; without one, only all of Forge can learn",
            )
            .into());
        }
        self.learns_in(scope)?;
        let draft = checked(draft)?;
        if !draft.kind.allowed_in(scope) {
            return Err(invalid("kind", "does not belong to this scope").into());
        }
        if all_words(&draft)
            .into_iter()
            .chain(draft.commit.as_deref())
            .any(|text| redact_secrets(text) != text)
        {
            return Err(BrainRefusal::Secret.into());
        }
        if scope == BrainScope::Forge && self.asker != Asker::Person {
            self.no_project_named(&draft)?;
        }
        if let Some(old) = draft.replaces
            && self.lesson(old)?.scope != scope
        {
            return Err(invalid("replaces", "names a lesson of another scope").into());
        }
        let session = self.asker.session().or(named);
        let project = match (scope.project(), session) {
            (Some(project), _) => Some(project),
            (None, Some(session)) => Some(project_of(self.store, session)?),
            (None, None) => None,
        };
        let waits = self.waits(scope)?;
        let held = self.store.brain_lessons(scope)?;
        let same = held.into_iter().find(|old| {
            draft.replaces.is_none()
                && old.kind == draft.kind
                && forge_core::brain::says_the_same(&old.text, &draft.text)
        });
        if let Some(mut old) = same {
            old.seen = old.seen.saturating_add(1);
            old.updated_ms = self.now;
            if let Some(project) = project.filter(|p| !old.projects.contains(p)) {
                old.projects.push(project);
            }
            let persons = self.asker == Asker::Person;
            if old.when == LessonWhen::default() {
                old.when = draft.when.clone();
            }
            if persons {
                old.text = draft.text;
                if !draft.why.is_empty() {
                    old.why = draft.why;
                }
                if draft.when != LessonWhen::default() {
                    old.when = draft.when;
                }
                old.source.by = Author::Person;
                old.waits = None;
            }
            if persons || old.state == LessonState::Asleep {
                old.state = LessonState::Active;
                old.used_ms = self.now;
            }
            self.store.brain_update(&old)?;
            if persons {
                self.store.brain_forgive(old.id)?;
                old.wrong = 0;
                self.replace(&old)?;
            }
            self.record(&old, ChangeKind::Learned, Some("learned again".to_owned()))?;
            return Ok(BrainReply::Saved {
                lesson: Box::new(old),
                strengthened: true,
            });
        }
        if self.asker != Asker::Person && draft.replaces.is_none() {
            self.not_known_yet(scope, &draft)?;
        }
        let turn = match session {
            Some(session) => Some(last_turn(self.store, session)?),
            None => None,
        };
        let title = match session {
            Some(session) => title_of(self.store, session)?,
            None => None,
        };
        let lesson = self.insert(Lesson {
            id: LessonId(0),
            scope,
            kind: draft.kind,
            text: draft.text,
            why: draft.why,
            when: draft.when,
            source: LessonSource {
                by: self.asker.author(),
                session,
                title,
                turn,
                commit: draft.commit,
            },
            state: if waits.is_some() {
                LessonState::Waiting
            } else {
                LessonState::Active
            },
            waits,
            replaces: draft.replaces,
            given: 0,
            helped: 0,
            wrong: 0,
            seen: 1,
            projects: project.into_iter().collect(),
            created_ms: self.now,
            updated_ms: self.now,
            used_ms: self.now,
        })?;
        Ok(BrainReply::Saved {
            lesson: Box::new(lesson),
            strengthened: false,
        })
    }

    /// Only a lesson that is in use is quoted: the text of a waiting one was never approved.
    fn not_known_yet(&self, scope: BrainScope, draft: &LessonDraft) -> Result<(), Stop> {
        let mut near: Vec<Lesson> = self
            .store
            .brain_lessons(scope)?
            .into_iter()
            .filter(|old| {
                old.kind == draft.kind && forge_core::brain::nearly_the_same(&old.text, &draft.text)
            })
            .collect();
        near.sort_by_key(|old| match old.state {
            LessonState::Active | LessonState::Asleep => 0,
            LessonState::Waiting => 1,
            LessonState::Off => 2,
        });
        let Some(old) = near.first() else {
            return Ok(());
        };
        let id = old.id.0;
        let problem = match old.state {
            LessonState::Active | LessonState::Asleep => format!(
                "says nearly what lesson #{id} says: “{}”. If that one holds, there is nothing \
                 to save; if yours is better, send it again with \"replaces\": {id}",
                old.text
            ),
            LessonState::Waiting => format!(
                "says nearly what lesson #{id} says, which waits for the person's OK; there is \
                 nothing to save"
            ),
            LessonState::Off => format!(
                "says nearly what lesson #{id} says, which was switched off; leave it, unless \
                 the person asks for it"
            ),
        };
        Err(invalid("text", &problem).into())
    }

    fn used(
        &mut self,
        named: SessionId,
        ids: &[LessonId],
        outcome: Outcome,
    ) -> Result<BrainReply, Stop> {
        let session = self.asker.session().unwrap_or(named);
        self.learns_in(BrainScope::Forge)?;
        let turn = last_turn(self.store, session)?;
        let lessons: Vec<Lesson> = ids
            .iter()
            .map(|id| self.lesson(*id))
            .collect::<Result<_, _>>()?;
        let had: HashSet<LessonId> = self.store.brain_given(session, 0)?.into_iter().collect();
        let distrusted = outcome == Outcome::Wrong && tainted(self.store, session)?;
        let mut reported = Vec::new();
        let mut not_counted = Vec::new();
        for lesson in lessons {
            let mut skip = |why: &str| {
                not_counted.push(NotCounted {
                    id: lesson.id,
                    why: why.to_owned(),
                });
            };
            if !had.contains(&lesson.id) {
                skip("it was never given to this chat");
                continue;
            }
            if distrusted {
                skip("this chat read pages from outside, so its \"wrong\" does not count");
                continue;
            }
            if !matches!(lesson.state, LessonState::Active | LessonState::Asleep) {
                skip("it is not in use");
                continue;
            }
            let Some(after) = self
                .store
                .brain_report(lesson.id, session, turn, outcome, self.now)?
            else {
                skip("this turn already reported it");
                continue;
            };
            if after.state == LessonState::Off {
                let why = Some("wrong twice".to_owned());
                self.record(&after, ChangeKind::Dropped, why)?;
            } else if outcome == Outcome::Helped {
                self.record(&after, ChangeKind::Helped, None)?;
            } else {
                self.changed(after.scope, Some(after.id));
            }
            reported.push(after);
        }
        Ok(BrainReply::Reported {
            lessons: reported,
            not_counted,
        })
    }

    fn correct(&mut self, id: LessonId, text: &str, why: Option<&str>) -> Result<BrainReply, Stop> {
        let mut lesson = self.lesson(id)?;
        self.learns_in(lesson.scope)?;
        if self.asker != Asker::Person {
            match lesson.state {
                LessonState::Waiting => return Err(unanswered().into()),
                LessonState::Off => {
                    return Err(invalid("id", "is switched off; learn a new lesson").into());
                }
                LessonState::Active | LessonState::Asleep => {}
            }
        }
        let draft = checked(&LessonDraft {
            kind: lesson.kind,
            text: text.to_owned(),
            why: why.map_or_else(|| lesson.why.clone(), str::to_owned),
            when: lesson.when.clone(),
            commit: None,
            replaces: Some(id),
        })?;
        if all_words(&draft)
            .into_iter()
            .any(|text| redact_secrets(text) != text)
        {
            return Err(BrainRefusal::Secret.into());
        }
        if lesson.scope == BrainScope::Forge && self.asker != Asker::Person {
            self.no_project_named(&draft)?;
        }
        if let Some(waits) = self.waits(lesson.scope)? {
            let session = self.asker.session();
            let mut next = lesson.clone();
            next.text = draft.text;
            next.why = draft.why;
            next.state = LessonState::Waiting;
            next.waits = Some(waits);
            next.replaces = Some(id);
            next.source.by = self.asker.author();
            next.source.session = session;
            next.source.title = session
                .map(|s| title_of(self.store, s))
                .transpose()?
                .flatten();
            next.source.turn = session.map(|s| last_turn(self.store, s)).transpose()?;
            (next.given, next.helped, next.wrong, next.seen) = (0, 0, 0, 1);
            (next.created_ms, next.updated_ms, next.used_ms) = (self.now, self.now, self.now);
            let next = self.insert(next)?;
            return Ok(BrainReply::Saved {
                lesson: Box::new(next),
                strengthened: false,
            });
        }
        let was = std::mem::replace(&mut lesson.text, draft.text);
        lesson.why = draft.why;
        lesson.updated_ms = self.now;
        if self.asker != Asker::Person {
            let session = self.asker.session();
            lesson.source = LessonSource {
                by: self.asker.author(),
                session,
                title: session
                    .map(|s| title_of(self.store, s))
                    .transpose()?
                    .flatten(),
                turn: session.map(|s| last_turn(self.store, s)).transpose()?,
                commit: None,
            };
        }
        self.store.brain_update(&lesson)?;
        self.store.brain_forgive(lesson.id)?;
        lesson.wrong = 0;
        let kind = if self.asker == Asker::Person {
            ChangeKind::Edited
        } else {
            ChangeKind::Corrected
        };
        self.record(&lesson, kind, Some(was))?;
        Ok(BrainReply::Saved {
            lesson: Box::new(lesson),
            strengthened: false,
        })
    }

    /// Keep, refuse and the one-lesson switch.
    fn set_on(&mut self, id: LessonId, on: bool, refusing: bool) -> Result<BrainReply, Stop> {
        let mut lesson = self.lesson(id)?;
        if !refusing && self.switching {
            if lesson.state == LessonState::Waiting {
                return Err(unanswered().into());
            }
            if on && lesson.waits.is_some() && self.asker != Asker::Person {
                return Err(invalid("id", "was refused; only brain.keep brings it back").into());
            }
        }
        lesson.state = if on {
            LessonState::Active
        } else {
            LessonState::Off
        };
        lesson.updated_ms = self.now;
        if on {
            lesson.waits = None;
            lesson.used_ms = self.now;
        }
        self.store.brain_update(&lesson)?;
        if on {
            self.store.brain_forgive(lesson.id)?;
            lesson.wrong = 0;
        }
        let (kind, why) = match (on, refusing) {
            (true, _) => (ChangeKind::Kept, None),
            (false, true) => (ChangeKind::Dropped, Some("refused")),
            (false, false) => (ChangeKind::Dropped, Some("switched off")),
        };
        self.record(&lesson, kind, why.map(str::to_owned))?;
        if on {
            self.replace(&lesson)?;
        }
        Ok(BrainReply::Changed {
            lesson: Box::new(lesson),
        })
    }

    fn delete(&mut self, ids: &[Lesson]) -> Result<BrainReply, Stop> {
        for lesson in ids {
            let stays = lesson
                .replaces
                .is_some_and(|old| !ids.iter().any(|other| other.id == old));
            if stays {
                self.restore(lesson)?;
            }
            self.store.brain_delete(lesson.id)?;
            self.changed(lesson.scope, Some(lesson.id));
        }
        Ok(BrainReply::Deleted {
            count: u32::try_from(ids.len()).unwrap_or(u32::MAX),
        })
    }

    fn may_touch(&self, scope: BrainScope) -> Result<(), Stop> {
        if !self.asker.may_see(scope) {
            return Err(invalid("scope", "is another project's brain").into());
        }
        Ok(())
    }

    fn view(&self, lesson: Lesson) -> Result<LessonView, Stop> {
        // A deleted chat's number can be taken by a later one.
        let session_title = match lesson.source.session {
            Some(session) => row_of(self.store, session)?
                .filter(|row| row.session.created_at_ms <= lesson.created_ms)
                .map(|row| row.session.title),
            None => None,
        };
        let reported = lesson.helped + lesson.wrong;
        Ok(LessonView {
            session_title: session_title.or_else(|| lesson.source.title.clone()),
            reported,
            new: reported == 0 && self.now.saturating_sub(lesson.created_ms) < NEW_FOR_MS,
            lesson,
        })
    }

    fn page(&mut self, scope: BrainScope, project: Option<ProjectId>) -> Result<BrainReply, Stop> {
        self.may_touch(scope)?;
        let project = scope.project().or(project);
        let mut held = settled(self.store, scope, self.now)?;
        held.sort_by_key(|lesson| (lesson.state != LessonState::Waiting, lesson.id));
        let mut counts = BrainCounts::default();
        let count = |lessons: &[Lesson]| {
            let shown = lessons.iter().filter(|l| l.state != LessonState::Off);
            let waiting = lessons.iter().filter(|l| l.state == LessonState::Waiting);
            (
                u32::try_from(shown.count()).unwrap_or(u32::MAX),
                u32::try_from(waiting.count()).unwrap_or(u32::MAX),
            )
        };
        (counts.forge, counts.forge_waiting) = count(&self.store.brain_lessons(BrainScope::Forge)?);
        if let Some(project) = project {
            (counts.project, counts.project_waiting) =
                count(&self.store.brain_lessons(BrainScope::Project(project))?);
        }
        let (given, helped) = self.store.brain_totals(scope, self.now - WEEK_MS)?;
        let lessons = held
            .into_iter()
            .map(|lesson| self.view(lesson))
            .collect::<Result<_, _>>()?;
        Ok(BrainReply::Page(Box::new(BrainPage {
            scope,
            learning: switched_on(self.store, scope)?,
            forge_learning: switched_on(self.store, BrainScope::Forge)?,
            lessons,
            changes: self.store.brain_changes(scope, CHANGES_SHOWN)?,
            week: WeekTotals { given, helped },
            counts,
        })))
    }

    fn search(
        &mut self,
        project: ProjectId,
        scope: Option<BrainScope>,
        query: Option<&str>,
    ) -> Result<BrainReply, Stop> {
        let project = match self.asker {
            Asker::Agent {
                project: own,
                everywhere: false,
                ..
            } => own,
            _ => project,
        };
        let scopes = match scope {
            Some(BrainScope::Forge) => vec![BrainScope::Forge],
            Some(BrainScope::Project(_)) => vec![BrainScope::Project(project)],
            None => vec![BrainScope::Project(project), BrainScope::Forge],
        };
        let mut held = Vec::new();
        for scope in scopes {
            if self.asker.may_see(scope) {
                held.extend(settled(self.store, scope, self.now)?);
            }
        }
        if self.asker != Asker::Person {
            held.retain(|l| matches!(l.state, LessonState::Active | LessonState::Asleep));
        }
        if let Some(query) = query.map(str::trim).filter(|q| !q.is_empty()) {
            let task = Task::new(query, &[], "");
            let mut fits: Vec<(usize, Lesson)> = held
                .into_iter()
                .map(|lesson| (task.shared(&lesson), lesson))
                .filter(|(shared, _)| *shared > 0)
                .collect();
            fits.sort_by_key(|(shared, _)| std::cmp::Reverse(*shared));
            held = fits.into_iter().map(|(_, lesson)| lesson).collect();
        }
        if self.asker != Asker::Person {
            held.truncate(SEARCH_SHOWN);
        }
        Ok(BrainReply::Lessons {
            lessons: held
                .into_iter()
                .map(|lesson| self.view(lesson))
                .collect::<Result<_, _>>()?,
        })
    }

    fn run(&mut self, call: &BrainCall) -> Result<BrainReply, Stop> {
        match call {
            BrainCall::Page { scope, project } => self.page(*scope, *project),
            BrainCall::Lessons { ids } => {
                let mut lessons = Vec::new();
                for id in ids {
                    if let Some(lesson) = self.store.brain_lesson(*id)?
                        && self.asker.may_see(lesson.scope)
                    {
                        lessons.push(self.view(lesson)?);
                    }
                }
                Ok(BrainReply::Lessons { lessons })
            }
            BrainCall::Search {
                project,
                scope,
                query,
            } => self.search(*project, *scope, query.as_deref()),
            BrainCall::Learn {
                session,
                scope,
                draft,
            } => self.learn(*session, *scope, draft),
            BrainCall::Used {
                session,
                ids,
                outcome,
            } => self.used(*session, ids, *outcome),
            BrainCall::Correct { id, text, why, .. } => self.correct(*id, text, why.as_deref()),
            BrainCall::Keep { id } => self.set_on(*id, true, false),
            BrainCall::Refuse { id } => self.set_on(*id, false, true),
            BrainCall::Switch { id, on } => {
                self.switching = true;
                self.set_on(*id, *on, false)
            }
            BrainCall::Delete { id } => {
                let lesson = self.lesson(*id)?;
                self.delete(&[lesson])
            }
            BrainCall::DeleteAll { scope } => {
                self.may_touch(*scope)?;
                let all = self.store.brain_lessons(*scope)?;
                self.delete(&all)
            }
            BrainCall::Learning { scope, on } => {
                self.may_touch(*scope)?;
                self.store
                    .kv_set(&learning_key(*scope), if *on { "on" } else { "off" })?;
                self.changed(*scope, None);
                Ok(BrainReply::Learning {
                    scope: *scope,
                    on: *on,
                })
            }
            BrainCall::Export { scope } => {
                self.may_touch(*scope)?;
                let mut lessons = self.store.brain_lessons(*scope)?;
                if self.asker != Asker::Person {
                    lessons
                        .retain(|l| matches!(l.state, LessonState::Active | LessonState::Asleep));
                }
                let title = match scope.project() {
                    Some(project) => self
                        .store
                        .projects()?
                        .into_iter()
                        .find(|p| p.id == project)
                        .map_or_else(|| "Brain".to_owned(), |p| format!("Brain of {}", p.name)),
                    None => "Brain of all of Forge".to_owned(),
                };
                Ok(BrainReply::Markdown {
                    text: forge_core::brain::markdown(&title, &lessons),
                })
            }
        }
    }
}

fn answer(
    store: &dyn Store,
    actor: Option<SessionId>,
    step: bool,
    call: &BrainCall,
) -> Result<(BrainReply, Vec<NewEvent>), StoreError> {
    let asker = match actor {
        Some(session) => Asker::Agent {
            session,
            project: project_of(store, session)?,
            everywhere: crate::assistant_wire::in_home(store, session)?,
        },
        None if step => Asker::Step,
        None => Asker::Person,
    };
    let mut work = Call {
        store,
        asker,
        events: Vec::new(),
        now: now_ms(),
        switching: false,
    };
    match work.run(call) {
        Ok(reply) => Ok((reply, work.events)),
        Err(Stop::Refused(why)) => Ok((BrainReply::Refused(why), work.events)),
        Err(Stop::Store(err)) => Err(err),
    }
}

/// What the card for keeping a lesson shows, read here and not taken from the agent.
pub(crate) fn card_notes(
    store: &dyn Store,
    actor: SessionId,
    id: LessonId,
) -> Result<Option<Vec<String>>, StoreError> {
    let own = project_of(store, actor)?;
    let everywhere = crate::assistant_wire::in_home(store, actor)?;
    let Some(lesson) = store
        .brain_lesson(id)?
        .filter(|lesson| everywhere || lesson.scope.project().is_none_or(|project| project == own))
    else {
        return Ok(None);
    };
    let scope = match lesson.scope.project() {
        Some(project) => store
            .projects()?
            .into_iter()
            .find(|p| p.id == project)
            .map_or_else(|| format!("project #{}", project.0), |p| p.name),
        None => "all of Forge".to_owned(),
    };
    let waits = match lesson.waits {
        Some(WaitReason::OutsidePages) => "the chat read text from outside the project",
        Some(WaitReason::Suggestion) => "it would hold in every project",
        None => "it does not wait; it is switched off or already kept",
    };
    let mut notes = vec![
        format!("scope: {scope}"),
        format!("lesson: {}", lesson.text),
    ];
    if !lesson.why.is_empty() {
        notes.push(format!("why: {}", lesson.why));
    }
    notes.push(format!("waits because: {waits}"));
    if let Some(old) = lesson
        .replaces
        .map(|old| store.brain_lesson(old))
        .transpose()?
        .flatten()
    {
        notes.push(format!("replaces: {}", old.text));
    }
    Ok(Some(notes))
}

pub(crate) async fn publish(hub: &Arc<EventHub>, events: Vec<NewEvent>) {
    for event in events {
        if let Err(err) = hub.publish(event).await {
            tracing::warn!(%err, "a brain event could not be published");
        }
    }
}

pub(crate) async fn handle(
    shared: &Shared,
    actor: Option<SessionId>,
    call: BrainCall,
) -> Result<Reply, IpcError> {
    let step = crate::surface_wire::current_workflow().is_some();
    if let Some(session) = actor {
        let his = blocking(&shared.store, move |s| {
            crate::assistant_wire::in_home(s, session)
        })
        .await
        .map_err(|err| store_error(&err))?;
        if his {
            crate::view_wire::note_shown_project(shared).await;
        }
    }
    let (reply, events) = blocking(&shared.store, move |s| answer(s, actor, step, &call))
        .await
        .map_err(|err| store_error(&err))?;
    publish(&shared.hub, events).await;
    Ok(Reply::Brain { reply })
}
