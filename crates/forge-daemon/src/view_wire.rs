use std::sync::Mutex;
use std::time::Duration;

use forge_core::ipc::{IpcError, IpcErrorCode, Reply};
use forge_core::ipc_view::{NO_WINDOW, PanelCall, ViewCall, ViewReply, ViewState};
use forge_core::surface::view::{CALL_EVENT_KIND, CHANGED_EVENT_KIND, changed_payload};
use forge_core::{EventSeq, NewEvent, SessionId, Topic};
use tokio::sync::Notify;
use tokio::time::Instant;

use forge_store::StoreError;

use crate::hub::blocking;
use crate::server::{Shared, store_error};

const CONFIRM_WAIT: Duration = Duration::from_secs(1);
const CALL_LIFE: Duration = Duration::from_secs(30);

#[derive(Default)]
pub(crate) struct ViewSlot {
    last: Mutex<Option<(u64, ViewState)>>,
    asked: Mutex<Option<(u64, Instant)>>,
    reported: Notify,
}

impl std::fmt::Debug for ViewSlot {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ViewSlot").finish_non_exhaustive()
    }
}

impl ViewSlot {
    fn asked(&self, call: EventSeq) {
        let mut asked = self
            .asked
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        *asked = (*asked).max(Some((call.0, Instant::now())));
    }

    fn confirmed(&self, state: &ViewState) -> bool {
        self.asked
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .is_none_or(|(call, at)| state.handled >= Some(call) || at.elapsed() > CALL_LIFE)
    }

    async fn settled(&self) -> Option<ViewState> {
        let deadline = Instant::now() + CONFIRM_WAIT;
        loop {
            let reported = self.reported.notified();
            tokio::pin!(reported);
            reported.as_mut().enable();
            let state = self.current()?;
            if self.confirmed(&state) {
                return Some(state);
            }
            if tokio::time::timeout_at(deadline, reported).await.is_err() {
                return Some(ViewState {
                    unconfirmed: true,
                    ..state
                });
            }
        }
    }

    pub(crate) fn has_window(&self) -> bool {
        self.last
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .is_some()
    }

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

async fn publish(
    shared: &Shared,
    kind: &str,
    payload: serde_json::Value,
) -> Result<EventSeq, IpcError> {
    shared
        .hub
        .publish(NewEvent {
            topic: Topic::daemon(),
            kind: kind.to_owned(),
            payload,
        })
        .await
        .map(|event| event.seq)
        .map_err(|err| store_error(&err))
}

/// The assistant's pages open in the project the window shows, also when the person switched
/// to it while he works.
pub(crate) async fn note_shown_project(shared: &Shared) {
    let Some(shown) = shared.view.settled().await.and_then(|state| state.project) else {
        return;
    };
    let noted = blocking(&shared.store, move |s| {
        crate::assistant_wire::note_open(s, shown)
    })
    .await;
    if let Err(err) = noted {
        tracing::debug!(%err, project = shown.0, "shown project not noted");
    }
}

async fn check_page(shared: &Shared, session: SessionId) -> Result<(), IpcError> {
    let head = blocking(&shared.store, move |s| s.head_by_session(session))
        .await
        .map_err(|err| store_error(&err))?;
    if head.is_some() {
        return Err(refused(
            IpcErrorCode::BadInput,
            "a head does not open screens for the person; give the page's address to the lead",
        ));
    }
    let place = shared.browser.place(session, false).await;
    let page = place.map_err(|err| refused(IpcErrorCode::Internal, err.to_string()))?;
    let shown = shared.view.settled().await.and_then(|state| state.project);
    if shown == Some(page) {
        return Ok(());
    }
    let why = match shown {
        Some(shown) => format!("the window shows project #{}", shown.0),
        None => "no project is open in the window".to_owned(),
    };
    Err(refused(
        IpcErrorCode::BadInput,
        format!(
            "the person cannot see this page: it is in project #{}, and {why}. Give them its address, or call project.switch first if they asked for that project",
            page.0
        ),
    ))
}

async fn check_chat(shared: &Shared, session: SessionId) -> Result<(), IpcError> {
    let found = blocking(&shared.store, move |s| {
        let project = s.session_row(session)?.session.project;
        let his = crate::assistant_wire::home(s)? == Some(project);
        Ok((project, s.head_by_session(session)?, his))
    })
    .await;
    let (project, head, his) = match found {
        Ok(found) => found,
        Err(StoreError::NotFound(_)) => {
            return Err(refused(
                IpcErrorCode::NoSuchSession,
                format!("no session #{}; read sessions for the ids", session.0),
            ));
        }
        Err(err) => return Err(store_error(&err)),
    };
    if let Some(head) = head {
        return Err(refused(
            IpcErrorCode::BadInput,
            format!(
                "session #{} is a Hydra head; use heads.focus {{\"session\": {}, \"head\": {}}}",
                session.0, head.lead.0, head.id.0
            ),
        ));
    }
    if his {
        return Err(refused(
            IpcErrorCode::BadInput,
            "the assistant's chat has its own screen; use panel.show {\"item\": \"assistant\"}"
                .to_owned(),
        ));
    }
    if shared.view.current().and_then(|state| state.project) != Some(project) {
        return Err(refused(
            IpcErrorCode::BadInput,
            format!(
                "session #{} is in project #{}, which the window does not show; call project.switch first",
                session.0, project.0
            ),
        ));
    }
    Ok(())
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
            shared.view.reported.notify_waiters();
            let same = before.as_ref().is_some_and(|old| old.looks_like(&state));
            let changed = !same && (open || before.is_some());
            if changed {
                publish(shared, CHANGED_EVENT_KIND, changed_payload(&state)).await?;
            }
            answer(ViewReply::Asked)
        }
        ViewCall::Read => match shared.view.settled().await {
            Some(state) => answer(ViewReply::State(state)),
            None => Ok(unavailable()),
        },
        other => {
            if !shared.view.has_window() {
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
            if let ViewCall::Panel(PanelCall::Chat { session }) = &other {
                check_chat(shared, *session).await?;
            }
            if let ViewCall::Browser {
                show: true,
                session: Some(session),
            } = &other
            {
                check_page(shared, *session).await?;
            }
            let payload = serde_json::to_value(&other)
                .map_err(|err| refused(IpcErrorCode::Internal, err.to_string()))?;
            let call = publish(shared, CALL_EVENT_KIND, payload).await?;
            shared.view.asked(call);
            answer(ViewReply::Asked)
        }
    }
}
