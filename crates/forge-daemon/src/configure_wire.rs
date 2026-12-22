use forge_core::SessionId;
use forge_core::agent::SessionPatch;
use forge_core::ipc::{IpcError, IpcErrorCode, Reply};
use forge_core::ipc_session::{Choice, SessionConfig, SessionError, SessionReply};
use forge_core::surface::sessions::configured;
use forge_store::StoreError;

use crate::hub::blocking;
use crate::server::{Shared, refused, store_error};
use crate::surface_wire::agent_needs_approval;
use crate::turns::TurnError;

pub(crate) async fn configure(
    shared: &Shared,
    actor: Option<SessionId>,
    session: SessionId,
    change: SessionConfig,
) -> Result<Reply, IpcError> {
    if agent_needs_approval(actor) {
        return Ok(refused(SessionError::Refused(
            "an agent configures a session only after the user allows it on an approval card"
                .to_owned(),
        )));
    }
    let found = blocking(&shared.store, move |s| {
        let row = s.session_row(session)?;
        let head = s.head_by_session(session)?;
        Ok((row, head.is_some()))
    })
    .await;
    let (row, is_head) = match found {
        Ok(found) => found,
        Err(StoreError::NotFound(_)) => return Ok(refused(SessionError::NotFound)),
        Err(err) => return Err(store_error(&err)),
    };
    if is_head {
        return Ok(refused(SessionError::Refused(format!(
            "session #{} is a Hydra head; its engine comes from its lead's pair",
            session.0
        ))));
    }
    if let Some(Choice::Set(pair)) = &change.pair
        && !crate::pairs_wire::offered(shared, pair).await?
    {
        return Ok(refused(SessionError::BadInput(format!(
            "no Hydra pair `{}`; forge_read(\"pairs\") lists them",
            pair.as_str()
        ))));
    }
    let patch = SessionPatch {
        title: None,
        settings: Some(configured(&row.settings, &change)),
    };
    match shared.turns.update_session(session, patch).await {
        Ok(row) => Ok(Reply::Session {
            reply: SessionReply::Configured(Box::new(row)),
        }),
        Err(TurnError::NoSuchSession) => Ok(refused(SessionError::NotFound)),
        Err(TurnError::BadInput(why)) => Ok(refused(SessionError::BadInput(why))),
        Err(err) => Err(IpcError {
            code: IpcErrorCode::Internal,
            message: err.to_string(),
        }),
    }
}

pub(crate) async fn pin(
    shared: &Shared,
    session: SessionId,
    pinned: bool,
) -> Result<Reply, IpcError> {
    let found = blocking(&shared.store, move |s| s.session_row(session)).await;
    let row = match found {
        Ok(row) => row,
        Err(StoreError::NotFound(_)) => return Ok(refused(SessionError::NotFound)),
        Err(err) => return Err(store_error(&err)),
    };
    let mut settings = row.settings;
    settings.pinned = pinned;
    let patch = SessionPatch {
        title: None,
        settings: Some(settings),
    };
    match shared.turns.update_session(session, patch).await {
        Ok(row) => Ok(Reply::Session {
            reply: SessionReply::Configured(Box::new(row)),
        }),
        Err(TurnError::NoSuchSession) => Ok(refused(SessionError::NotFound)),
        Err(TurnError::BadInput(why)) => Ok(refused(SessionError::BadInput(why))),
        Err(err) => Err(IpcError {
            code: IpcErrorCode::Internal,
            message: err.to_string(),
        }),
    }
}
