use std::sync::Mutex;

use forge_core::ipc::{IpcError, IpcErrorCode, Reply};
use forge_core::ipc_view::{NO_WINDOW, ViewCall, ViewReply, ViewState};
use forge_core::surface::view::{CALL_EVENT_KIND, CHANGED_EVENT_KIND, changed_payload};
use forge_core::{NewEvent, Topic};

use forge_store::StoreError;

use crate::hub::blocking;
use crate::server::{Shared, store_error};

#[derive(Default)]
pub(crate) struct ViewSlot {
    last: Mutex<Option<(u64, ViewState)>>,
}

impl std::fmt::Debug for ViewSlot {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ViewSlot").finish_non_exhaustive()
    }
}

impl ViewSlot {
    fn current(&self) -> Option<ViewState> {
        self.last
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .as_ref()
            .map(|(_, state)| state.clone())
    }

    fn replace(&self, next: Option<(u64, ViewState)>) -> Option<ViewState> {
        std::mem::replace(
            &mut *self
                .last
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner),
            next,
        )
        .map(|(_, state)| state)
    }

    pub(crate) fn release(&self, connection: u64) -> bool {
        let mut slot = self
            .last
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if slot.as_ref().is_some_and(|(owner, _)| *owner == connection) {
            *slot = None;
            return true;
        }
        false
    }
}

fn refused(code: IpcErrorCode, message: impl Into<String>) -> IpcError {
    IpcError {
        code,
        message: message.into(),
    }
}

fn unavailable() -> Reply {
    Reply::View {
        reply: ViewReply::Unavailable {
            why: NO_WINDOW.to_owned(),
        },
    }
}

fn answer(reply: ViewReply) -> Result<Reply, IpcError> {
    Ok(Reply::View { reply })
}

async fn publish(shared: &Shared, kind: &str, payload: serde_json::Value) -> Result<(), IpcError> {
    shared
        .hub
        .publish(NewEvent {
            topic: Topic::daemon(),
            kind: kind.to_owned(),
            payload,
        })
        .await
        .map(|_| ())
        .map_err(|err| store_error(&err))
}

pub(crate) async fn handle(
    shared: &Shared,
    connection: u64,
    call: ViewCall,
) -> Result<Reply, IpcError> {
    match call {
        ViewCall::Report(state) => {
            let open = state.window_open;
            let next = open.then(|| (connection, state.clone()));
            let before = shared.view.replace(next);
            let changed = before.as_ref() != Some(&state) && (open || before.is_some());
            if changed {
                publish(shared, CHANGED_EVENT_KIND, changed_payload(&state)).await?;
            }
            answer(ViewReply::Asked)
        }
        ViewCall::Read => match shared.view.current() {
            Some(state) => answer(ViewReply::State(state)),
            None => Ok(unavailable()),
        },
        other => {
            if shared.view.current().is_none() {
                return Ok(unavailable());
            }
            if let ViewCall::FocusHead {
                lead,
                head: Some(head),
            } = &other
            {
                let (lead, head) = (*lead, *head);
                let found = match blocking(&shared.store, move |s| s.head(head)).await {
                    Ok(rec) => Some(rec).filter(|rec| rec.lead == lead),
                    Err(StoreError::NotFound(_)) => None,
                    Err(err) => return Err(store_error(&err)),
                };
                if found.is_none() {
                    return Err(refused(
                        IpcErrorCode::BadInput,
                        format!(
                            "head {} is not a head of session {}; read team.list for the ids",
                            head.0, lead.0
                        ),
                    ));
                }
            }
            let payload = serde_json::to_value(&other)
                .map_err(|err| refused(IpcErrorCode::Internal, err.to_string()))?;
            publish(shared, CALL_EVENT_KIND, payload).await?;
            answer(ViewReply::Asked)
        }
    }
}
