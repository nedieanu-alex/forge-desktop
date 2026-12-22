use forge_core::SessionId;
use forge_core::ipc::{IpcError, IpcErrorCode, Reply};
use forge_core::ipc_session::{SessionError, SessionReply};
use forge_core::surface::compact::{MAX_KEEP_TURNS, THEN_MAX_CHARS};

use crate::server::{Shared, refused};
use crate::turns::TurnError;

fn turn_error(err: TurnError) -> IpcError {
    match err {
        TurnError::NoSuchSession => IpcError {
            code: IpcErrorCode::NoSuchSession,
            message: err.to_string(),
        },
        other => IpcError {
            code: IpcErrorCode::Store,
            message: other.to_string(),
        },
    }
}

pub(crate) async fn compact(
    shared: &Shared,
    session: SessionId,
    keep_turns: u8,
    then: Option<String>,
) -> Result<Reply, IpcError> {
    if keep_turns > MAX_KEEP_TURNS {
        return Ok(refused(SessionError::BadInput(format!(
            "keep_turns is 0 to {MAX_KEEP_TURNS}"
        ))));
    }
    let then = then
        .map(|text| text.trim().to_owned())
        .filter(|text| !text.is_empty());
    if then
        .as_ref()
        .is_some_and(|text| text.chars().count() > THEN_MAX_CHARS)
    {
        return Ok(refused(SessionError::BadInput(format!(
            "then is at most {THEN_MAX_CHARS} characters"
        ))));
    }
    let ledger = match crate::ledger_wire::ledger(shared, session).await? {
        Reply::Session {
            reply: SessionReply::Ledger(found),
        } => found,
        _ => None,
    };
    let last_turns = if keep_turns == 0 {
        Vec::new()
    } else {
        match crate::transcript_wire::transcript(shared, session, None, keep_turns, None).await? {
            Reply::Session {
                reply: SessionReply::Transcript(page),
            } => page.turns,
            _ => Vec::new(),
        }
    };
    let followup = then.is_some();
    if let Err(err) = shared
        .turns
        .queue_compaction(session, ledger, last_turns, then)
        .await
        .map_err(turn_error)?
    {
        return Ok(refused(err));
    }
    Ok(Reply::Session {
        reply: SessionReply::CompactQueued { session, followup },
    })
}
