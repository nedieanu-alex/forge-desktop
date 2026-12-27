use std::collections::HashMap;
use std::path::{Path, PathBuf};

use forge_core::agent::{SessionPatch, SessionRow, SessionSettings, SessionStatus, TurnId};
use forge_core::alone::AloneEnd;
use forge_core::ipc::{IpcError, IpcErrorCode, Reply};
use forge_core::ipc_session::{
    ASSISTANT_TITLE, AssistantDay, AssistantView, AssistantWork, SessionError, SessionReply,
    assistant_settings,
};
use forge_core::settings::ASSISTANT_NAME;
use forge_core::surface::assistant::{
    BACK_LINE, NOTES_FILE, NOTES_FIRST, alone_line, ended_line, name_line, notes_block, open_line,
};
use forge_core::{Project, ProjectId, SessionId, UnixMs, now_ms};
use forge_store::{StartedSession, Store, StoreError};

use crate::hub::blocking;
use crate::server::{Shared, store_error};
use crate::surface_wire::{current_actor, current_device, current_workflow};
use crate::turns::TurnError;

const WORK_LIMIT: u32 = 50;

const DAYS_SHOWN: usize = 14;
const NOTES_EDIT_MAX: usize = 64 * 1024;
const HOME_FOLDER: &str = "assistant";
const HOME_KEY: &str = "assistant.home";
const SESSION_KEY: &str = "assistant.session";
const OPEN_KEY: &str = "assistant.open";
const DAY_MS: UnixMs = 86_400_000;

fn kept_project(s: &dyn Store, key: &str) -> Result<Option<ProjectId>, StoreError> {
    let kept = s.kv_get(key)?;
    Ok(kept.and_then(|id| id.parse().ok()).map(ProjectId))
}

pub(crate) fn home(s: &dyn Store) -> Result<Option<ProjectId>, StoreError> {
    kept_project(s, HOME_KEY)
}

pub(crate) fn listed(s: &dyn Store) -> Result<Vec<Project>, StoreError> {
    let home = home(s)?;
    let mut projects = s.projects()?;
    projects.retain(|project| Some(project.id) != home);
    Ok(projects)
}

pub(crate) fn open_project(s: &dyn Store) -> Result<Option<Project>, StoreError> {
    let Some(open) = kept_project(s, OPEN_KEY)? else {
        return Ok(None);
    };
    Ok(listed(s)?.into_iter().find(|project| project.id == open))
}

pub(crate) fn note_open(s: &dyn Store, project: ProjectId) -> Result<(), StoreError> {
    if kept_project(s, OPEN_KEY)? != Some(project)
        && listed(s)?.iter().any(|known| known.id == project)
    {
        s.kv_set(OPEN_KEY, &project.0.to_string())?;
    }
    Ok(())
}

pub(crate) fn in_home(s: &dyn Store, session: SessionId) -> Result<bool, StoreError> {
    let Some(home) = home(s)? else {
        return Ok(false);
    };
    match s.session_row(session) {
        Ok(row) => Ok(row.session.project == home),
        Err(StoreError::NotFound(_)) => Ok(false),
        Err(err) => Err(err),
    }
}

fn told_key(session: SessionId) -> String {
    format!("assistant.told.{}", session.0)
}

fn mark(row: &SessionRow) -> String {
    format!("{}:{}", row.session.id.0, row.session.created_at_ms)
}

pub(crate) fn current(s: &dyn Store) -> Result<Option<SessionRow>, StoreError> {
    let Some(kept) = s.kv_get(SESSION_KEY)? else {
        return Ok(None);
    };
    let Some(id) = kept.split(':').next().and_then(|id| id.parse().ok()) else {
        return Ok(None);
    };
    match s.session_row(SessionId(id)) {
        Ok(row) => Ok(Some(row).filter(|row| mark(row) == kept)),
        Err(StoreError::NotFound(_)) => Ok(None),
        Err(err) => Err(err),
    }
}

fn started(s: &dyn Store, assistant: &SessionRow) -> Result<Vec<StartedSession>, StoreError> {
    s.sessions_started_by(
        &format!("agent:{}", assistant.session.id.0),
        assistant.session.created_at_ms,
        WORK_LIMIT,
    )
}

fn utc_offset_ms() -> i64 {
    forge_auto::schedule::local_offset()
        .map_or(0, |offset| i64::from(offset.whole_seconds()) * 1000)
}

fn local_day(at: UnixMs) -> UnixMs {
    (at + utc_offset_ms()).div_euclid(DAY_MS)
}

fn day_is_over(s: &dyn Store, row: &SessionRow, now: UnixMs) -> Result<bool, StoreError> {
    if local_day(row.last_active_ms) >= local_day(now) || row.status == SessionStatus::Running {
        return Ok(false);
    }
    if crate::alone_wire::load(s)?.is_some() || crate::alone_wire::report(s)?.is_some() {
        return Ok(false);
    }
    if s.turns(row.session.id)?.is_empty() || started(s, row)?.iter().any(|work| work.running) {
        return Ok(false);
    }
    Ok(news(s, row.session.id)?.is_none_or(|news| news.line.is_none()))
}

fn today(s: &dyn Store) -> Result<Option<SessionRow>, StoreError> {
    match current(s)? {
        Some(row) if day_is_over(s, &row, now_ms())? => Ok(None),
        found => Ok(found),
    }
}

fn days(s: &dyn Store, home: ProjectId) -> Result<Vec<AssistantDay>, StoreError> {
    let mut days = Vec::new();
    for row in s.session_rows(home)? {
        if !s.turns(row.session.id)?.is_empty() {
            days.push(AssistantDay {
                session: row.session.id,
                started_ms: row.session.created_at_ms,
            });
        }
    }
    days.sort_by_key(|day| std::cmp::Reverse((day.started_ms, day.session.0)));
    days.truncate(DAYS_SHOWN);
    Ok(days)
}

fn notes_path(folder: &Path) -> PathBuf {
    folder.join(NOTES_FILE)
}

#[derive(Debug, Default)]
pub(crate) struct Facts {
    pub(crate) lines: String,
    pub(crate) notes: Option<String>,
}

pub(crate) fn facts(s: &dyn Store) -> Result<Facts, StoreError> {
    let name = crate::settings_wire::app_value(s, ASSISTANT_NAME)?;
    let name = name_line(name.as_str().unwrap_or_default());
    let open = open_project(s)?;
    let root = open
        .as_ref()
        .map(|project| project.root.to_string_lossy().into_owned())
        .unwrap_or_default();
    let open = open_line(
        open.as_ref()
            .map(|project| (project.id, project.name.as_str(), root.as_str())),
    );
    let home = home(s)?;
    let folder = s
        .projects()?
        .into_iter()
        .find(|project| Some(project.id) == home)
        .map(|project| project.root);
    let notes = folder
        .and_then(|folder| std::fs::read_to_string(notes_path(&folder)).ok())
        .and_then(|text| notes_block(&text));
    let mut lines = format!("{name}\n{open}");
    if let Some(alone) = crate::alone_wire::load(s)? {
        lines = format!("{lines}\n{}", alone_line(&alone, now_ms()));
    } else if crate::alone_wire::report(s)?.is_some_and(|report| report.end == AloneEnd::PersonBack)
    {
        lines = format!("{lines}\n{BACK_LINE}");
    }
    Ok(Facts { lines, notes })
}

fn work_of(row: StartedSession) -> AssistantWork {
    let (outcome, ended_ms) = match row.last_end {
        Some((_, end, at)) => (Some(end), Some(at)),
        None => (None, None),
    };
    AssistantWork {
        session: row.session,
        project: row.project,
        title: row.title,
        running: row.running,
        outcome,
        ended_ms,
    }
}

pub(crate) fn work_below(
    s: &dyn Store,
    his: &SessionRow,
) -> Result<Vec<AssistantWork>, StoreError> {
    let mut all = Vec::new();
    let mut above = started(s, his)?;
    for _ in 0..crate::his_rules::LINKS {
        let mut below = Vec::new();
        for row in &above {
            below.extend(started(s, &s.session_row(row.session)?)?);
        }
        all.extend(above.into_iter().map(work_of));
        above = below;
    }
    Ok(all)
}

pub(crate) fn work(s: &dyn Store, his: &SessionRow) -> Result<Vec<AssistantWork>, StoreError> {
    Ok(started(s, his)?.into_iter().map(work_of).collect())
}

#[derive(Debug, Default)]
pub(crate) struct Ended {
    pub(crate) line: Option<String>,
    before: String,
    told: String,
}

pub(crate) fn news(s: &dyn Store, session: SessionId) -> Result<Option<Ended>, StoreError> {
    let Some(assistant) = current(s)?.filter(|row| row.session.id == session) else {
        return Ok(None);
    };
    let kept = s.kv_get(&told_key(session))?.unwrap_or_default();
    let mut told: HashMap<i64, i64> = kept
        .split(',')
        .filter_map(|pair| {
            let (session, turn) = pair.split_once(':')?;
            Some((session.parse().ok()?, turn.parse().ok()?))
        })
        .collect();
    let mut ended = Vec::new();
    let mut keep = Vec::new();
    for row in started(s, &assistant)? {
        let id = row.session.0;
        let mut last_told = told.remove(&id);
        if let Some((TurnId(turn), _, _)) = row.last_end
            && !row.running
            && last_told != Some(turn)
        {
            last_told = Some(turn);
            ended.push(work_of(row));
        }
        keep.extend(last_told.map(|turn| format!("{id}:{turn}")));
    }
    Ok(Some(Ended {
        line: ended_line(&ended),
        before: kept,
        told: keep.join(","),
    }))
}

pub(crate) fn mark_told(
    s: &dyn Store,
    session: SessionId,
    ended: &Ended,
) -> Result<(), StoreError> {
    s.kv_set(&told_key(session), &ended.told)
}

pub(crate) fn forget_told(
    s: &dyn Store,
    session: SessionId,
    ended: &Ended,
) -> Result<(), StoreError> {
    s.kv_set(&told_key(session), &ended.before)
}

fn session_reply(reply: SessionReply) -> Reply {
    Reply::Session { reply }
}

pub(crate) async fn view(shared: &Shared, project: ProjectId) -> Result<Reply, IpcError> {
    let person = by_the_person();
    let view = blocking(&shared.store, move |s| {
        if person {
            note_open(s, project)?;
        }
        let Some(home) = home(s)? else {
            return Ok(AssistantView::default());
        };
        let mut view = AssistantView {
            home: Some(home),
            days: days(s, home)?,
            utc_offset_ms: utc_offset_ms(),
            ..AssistantView::default()
        };
        for day in &view.days {
            let by = format!("agent:{}", day.session.0);
            let chats = s.sessions_started_by(&by, day.started_ms, WORK_LIMIT)?;
            view.chats.extend(chats.iter().map(|chat| chat.session));
        }
        view.alone = crate::alone_wire::load(s)?.map(Box::new);
        if person {
            view.report = crate::alone_wire::report(s)?.map(Box::new);
        }
        if let Some(row) = today(s)? {
            view.session = Some(row.session.id);
            view.running = row.status == SessionStatus::Running;
            view.work = work(s, &row)?;
            view.days.retain(|day| day.session != row.session.id);
            view.row = person.then(|| Box::new(row));
        }
        Ok(view)
    })
    .await
    .map_err(|err| store_error(&err))?;
    Ok(session_reply(SessionReply::Assistant(view)))
}

fn failed(err: &TurnError) -> IpcError {
    IpcError {
        code: IpcErrorCode::Internal,
        message: err.to_string(),
    }
}

pub(crate) fn by_the_person() -> bool {
    current_actor().is_none() && current_workflow().is_none() && current_device().is_none()
}

async fn ensure_home(shared: &Shared) -> Result<ProjectId, TurnError> {
    let folder = shared.data.root().join(HOME_FOLDER);
    let made = folder.clone();
    let first = tokio::task::spawn_blocking(move || {
        std::fs::create_dir_all(&made)?;
        let notes = notes_path(&made);
        if notes.exists() {
            return Ok(());
        }
        std::fs::write(notes, NOTES_FIRST)
    })
    .await
    .map_err(|err| TurnError::BadInput(err.to_string()))?;
    first.map_err(|err: std::io::Error| {
        TurnError::BadInput(format!("the assistant's folder could not be made: {err}"))
    })?;
    let place = folder.clone();
    blocking(&shared.store, move |s| {
        let projects = s.projects()?;
        let old = home(s)?.and_then(|home| projects.iter().find(|project| project.id == home));
        match old {
            Some(old) if !old.root.is_dir() && !projects.iter().any(|p| p.root == place) => {
                s.move_project(old.id, &place)
            }
            _ => Ok(()),
        }
    })
    .await?;
    let (project, _) = shared.turns.open_project(folder).await?;
    let id = project.id;
    blocking(&shared.store, move |s| {
        s.kv_set(HOME_KEY, &id.0.to_string())
    })
    .await?;
    Ok(id)
}

pub(crate) async fn open(shared: &Shared, project: ProjectId) -> Result<Reply, IpcError> {
    if !by_the_person() {
        return Ok(session_reply(SessionReply::Refused(SessionError::Refused(
            "only the person starts the assistant, in the Forge window".to_owned(),
        ))));
    }
    let _one_at_a_time = shared.assistant_open.lock().await;
    let home = ensure_home(shared).await.map_err(|err| failed(&err))?;
    let found = blocking(&shared.store, move |s| {
        note_open(s, project)?;
        today(s)
    })
    .await
    .map_err(|err| store_error(&err))?;
    if let Some(row) = found {
        return Ok(session_reply(SessionReply::AssistantOpened(Box::new(row))));
    }
    let settings = assistant_settings(&shared.turns.engines().await);
    let made = shared
        .turns
        .create_session(home)
        .await
        .map_err(|err| failed(&err))?;
    let session = made.session.id;
    match keep(shared, session, settings).await {
        Ok(row) => Ok(session_reply(SessionReply::AssistantOpened(Box::new(row)))),
        Err(err) => {
            if let Err(err) = shared.turns.delete_session(session).await {
                tracing::warn!(%err, "a half-made assistant chat could not be removed");
            }
            Err(failed(&err))
        }
    }
}

async fn notes_file(shared: &Shared) -> Result<PathBuf, IpcError> {
    ensure_home(shared).await.map_err(|err| failed(&err))?;
    Ok(notes_path(&shared.data.root().join(HOME_FOLDER)))
}

fn read_notes(path: &Path) -> std::io::Result<String> {
    let bytes = std::fs::read(path)?;
    if bytes.len() > NOTES_EDIT_MAX {
        return Err(std::io::Error::other("the notes are too long to show here"));
    }
    String::from_utf8(bytes).map_err(std::io::Error::other)
}

fn notes_failed(err: &std::io::Error) -> Reply {
    session_reply(SessionReply::Refused(SessionError::Refused(format!(
        "the notes could not be used: {err}"
    ))))
}

pub(crate) async fn notes(
    shared: &Shared,
    save: Option<(String, String)>,
) -> Result<Reply, IpcError> {
    if !by_the_person() {
        return Ok(session_reply(SessionReply::Refused(SessionError::Refused(
            "only the person uses the notes page; the file is README.md in your folder".to_owned(),
        ))));
    }
    let path = notes_file(shared).await?;
    let done = tokio::task::spawn_blocking(move || {
        let now = match read_notes(&path) {
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => String::new(),
            read => read?,
        };
        let Some((text, was)) = save else {
            return Ok(now);
        };
        if now != was {
            return Err(std::io::Error::other(
                "he changed them in the meantime; open the page again",
            ));
        }
        if text.len() > NOTES_EDIT_MAX {
            return Err(std::io::Error::other("they are too long"));
        }
        std::fs::write(&path, &text)?;
        Ok(text)
    })
    .await
    .map_err(|err| failed(&TurnError::BadInput(err.to_string())))?;
    Ok(match done {
        Ok(text) => session_reply(SessionReply::AssistantNotes { text }),
        Err(err) => notes_failed(&err),
    })
}

async fn keep(
    shared: &Shared,
    session: SessionId,
    settings: SessionSettings,
) -> Result<SessionRow, TurnError> {
    let patch = SessionPatch {
        title: Some(ASSISTANT_TITLE.to_owned()),
        settings: Some(settings),
    };
    let row = shared.turns.update_session(session, patch).await?;
    let kept = mark(&row);
    blocking(&shared.store, move |s| {
        s.kv_set(&told_key(session), "")?;
        s.kv_set(SESSION_KEY, &kept)
    })
    .await?;
    Ok(row)
}
