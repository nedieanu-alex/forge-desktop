use std::collections::HashMap;

use forge_core::agent::{SessionPatch, SessionRow, SessionSettings, SessionStatus, TurnId};
use forge_core::ipc::{IpcError, IpcErrorCode, Reply};
use forge_core::ipc_session::{
    ASSISTANT_TITLE, AssistantView, AssistantWork, SessionError, SessionReply, assistant_settings,
};
use forge_core::surface::assistant::ended_line;
use forge_core::{ProjectId, SessionId};
use forge_store::{StartedSession, Store, StoreError};

use crate::hub::blocking;
use crate::server::{Shared, store_error};
use crate::surface_wire::{current_actor, current_device, current_workflow};
use crate::turns::TurnError;

const WORK_LIMIT: u32 = 50;

fn session_key(project: ProjectId) -> String {
    format!("assistant.session.{}", project.0)
}

fn told_key(session: SessionId) -> String {
    format!("assistant.told.{}", session.0)
}

fn mark(row: &SessionRow) -> String {
    format!("{}:{}", row.session.id.0, row.session.created_at_ms)
}

fn current(s: &dyn Store, project: ProjectId) -> Result<Option<SessionRow>, StoreError> {
    let Some(kept) = s.kv_get(&session_key(project))? else {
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

#[derive(Debug, Default)]
pub(crate) struct Ended {
    pub(crate) line: Option<String>,
    before: String,
    told: String,
}

pub(crate) fn news(
    s: &dyn Store,
    project: ProjectId,
    session: SessionId,
) -> Result<Option<Ended>, StoreError> {
    let Some(assistant) = current(s, project)?.filter(|row| row.session.id == session) else {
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
    let view = blocking(&shared.store, move |s| {
        let Some(row) = current(s, project)? else {
            return Ok(AssistantView::default());
        };
        Ok(AssistantView {
            session: Some(row.session.id),
            running: row.status == SessionStatus::Running,
            work: started(s, &row)?.into_iter().map(work_of).collect(),
        })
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

pub(crate) async fn open(shared: &Shared, project: ProjectId) -> Result<Reply, IpcError> {
    if current_actor().is_some() || current_workflow().is_some() || current_device().is_some() {
        return Ok(session_reply(SessionReply::Refused(SessionError::Refused(
            "only the person starts the assistant, in the Forge window".to_owned(),
        ))));
    }
    let _one_at_a_time = shared.assistant_open.lock().await;
    let (known, found) = blocking(&shared.store, move |s| {
        let known = s.projects()?.iter().any(|row| row.id == project);
        Ok((known, current(s, project)?))
    })
    .await
    .map_err(|err| store_error(&err))?;
    if let Some(row) = found {
        return Ok(session_reply(SessionReply::AssistantOpened(Box::new(row))));
    }
    if !known {
        return Ok(session_reply(SessionReply::Refused(
            SessionError::BadInput(format!("no project #{}", project.0)),
        )));
    }
    let settings = assistant_settings(&shared.turns.engines().await);
    let made = shared
        .turns
        .create_session(project)
        .await
        .map_err(|err| failed(&err))?;
    let session = made.session.id;
    match keep(shared, project, session, settings).await {
        Ok(row) => Ok(session_reply(SessionReply::AssistantOpened(Box::new(row)))),
        Err(err) => {
            if let Err(err) = shared.turns.delete_session(session).await {
                tracing::warn!(%err, "a half-made assistant chat could not be removed");
            }
            Err(failed(&err))
        }
    }
}

async fn keep(
    shared: &Shared,
    project: ProjectId,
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
        s.kv_set(&session_key(project), &kept)
    })
    .await?;
    Ok(row)
}
