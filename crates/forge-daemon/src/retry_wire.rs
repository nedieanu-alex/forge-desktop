use forge_core::agent::{AgentEvent, StartTurn, TurnRow};
use forge_core::engine::TurnEnd;
use forge_core::ipc::{IpcError, Reply};
use forge_core::ipc_session::{SessionError, SessionReply};
use forge_core::{SessionId, Topic};
use forge_store::{Store, StoreError};

use crate::hub::blocking;
use crate::server::{Shared, refused, store_error};
use crate::turns::{TurnError, TurnService};

const PAGE: usize = 500;

struct Sent {
    prompt: String,
    attachments: Vec<std::path::PathBuf>,
    approves_plan: Option<u32>,
}

fn sent_with(store: &dyn Store, session: SessionId, n: u32) -> Result<Option<Sent>, StoreError> {
    let topic = Topic::session(session);
    let mut after = None;
    loop {
        let events = store.events_after(after, Some(&topic), PAGE)?;
        for event in &events {
            if event.kind != "turn.started" {
                continue;
            }
            if let Ok(AgentEvent::TurnStarted {
                n: found,
                prompt,
                attachments,
                approves_plan,
                ..
            }) = serde_json::from_value::<AgentEvent>(event.payload.clone())
                && found == n
            {
                return Ok(Some(Sent {
                    prompt,
                    attachments,
                    approves_plan,
                }));
            }
        }
        match events.last() {
            Some(event) if events.len() == PAGE => after = Some(event.seq),
            Some(_) | None => return Ok(None),
        }
    }
}

fn reason(last: &TurnRow) -> Option<&'static str> {
    match last.outcome {
        None => Some("a turn is still running; wait for it to end, then retry"),
        Some(TurnEnd::Completed { .. }) => Some(
            "the latest turn finished normally, so there is nothing to retry; send a new message with session.send",
        ),
        Some(TurnEnd::Interrupted | TurnEnd::TimedOut { .. } | TurnEnd::Failed { .. }) => None,
    }
}

pub(crate) async fn retry(
    store: &std::sync::Arc<dyn Store>,
    turns: &TurnService,
    session: SessionId,
) -> Result<Reply, IpcError> {
    let row = match blocking(store, move |s| s.session_row(session)).await {
        Ok(row) => row,
        Err(StoreError::NotFound(_)) => return Ok(refused(SessionError::NotFound)),
        Err(err) => return Err(store_error(&err)),
    };
    let all = blocking(store, move |s| s.turns(session))
        .await
        .map_err(|err| store_error(&err))?;
    let Some(last) = all.into_iter().max_by_key(|turn| turn.n) else {
        return Ok(refused(SessionError::Refused(
            "this session has no turn yet, so there is nothing to retry; send a message first"
                .to_owned(),
        )));
    };
    if let Some(why) = reason(&last) {
        return Ok(refused(SessionError::Refused(why.to_owned())));
    }
    let n = last.n;
    let Some(sent) = blocking(store, move |s| sent_with(s, session, n))
        .await
        .map_err(|err| store_error(&err))?
    else {
        return Ok(refused(SessionError::Refused(
            "the last message was not found in this session's record; send it again by hand"
                .to_owned(),
        )));
    };
    let mut start = StartTurn::from_settings(session, sent.prompt, &row.settings);
    start.mode = last.mode;
    start.attachments = sent.attachments;
    start.approves_plan = sent.approves_plan;
    match turns.start_turn(start).await {
        Ok(turn) => Ok(Reply::Session {
            reply: SessionReply::Retried { turn },
        }),
        Err(TurnError::SessionBusy(why)) => Ok(refused(SessionError::Busy(why.to_owned()))),
        Err(TurnError::NoSuchSession) => Ok(refused(SessionError::NotFound)),
        Err(err) => Ok(refused(SessionError::Refused(err.to_string()))),
    }
}

pub(crate) async fn call(shared: &Shared, session: SessionId) -> Result<Reply, IpcError> {
    retry(&shared.store, &shared.turns, session).await
}
