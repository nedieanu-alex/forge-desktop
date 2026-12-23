use forge_core::acp::AgentId;
use forge_core::agent::{ModelId, SessionRow};
use forge_core::engine::EngineKind;
use forge_core::ipc::{IpcError, IpcErrorCode, Reply};
use forge_core::ipc_session::{ContextTurn, ContextView, SessionError, SessionReply};
use forge_core::ledger::{Ledger, LedgerPatch, LedgerView};
use forge_core::surface::ledger::{
    COMPACT_AT_KEY, CONTEXT_TURNS, DEFAULT_COMPACT_AT, MAX_COMPACT_AT, MIN_COMPACT_AT,
};
use forge_core::{NewEvent, SessionId, Topic, UnixMs, now_ms};
use forge_engines::models::context_window;
use forge_store::{LedgerRow, Store, StoreError};

use crate::hub::blocking;
use crate::server::{Shared, store_error};

const ATTEMPTS: usize = 3;

pub(crate) fn window_key(session: SessionId) -> String {
    format!("context.window.{}", session.0)
}

pub(crate) fn window_owner(
    engine: EngineKind,
    agent: Option<&AgentId>,
    model: Option<&ModelId>,
) -> String {
    format!(
        "{}/{}/{}",
        label(&engine),
        agent.map_or("", AgentId::as_str),
        model.map_or("", ModelId::as_str)
    )
}

pub(crate) fn kept_window(
    store: &dyn Store,
    session: SessionId,
    owner: &str,
) -> Result<Option<u64>, StoreError> {
    Ok(store.kv_get(&window_key(session))?.and_then(|value| {
        let (window, kept_for) = value.split_once(' ')?;
        (kept_for == owner).then(|| window.parse().ok()).flatten()
    }))
}

fn no_session(session: SessionId) -> IpcError {
    IpcError {
        code: IpcErrorCode::NoSuchSession,
        message: format!("no session #{}", session.0),
    }
}

fn session_exists(store: &dyn Store, session: SessionId) -> Result<Option<SessionRow>, StoreError> {
    match store.session_row(session) {
        Ok(row) => Ok(Some(row)),
        Err(StoreError::NotFound(_)) => Ok(None),
        Err(err) => Err(err),
    }
}

fn parse(doc: &str) -> Ledger {
    let mut ledger = serde_json::from_str::<Ledger>(doc).unwrap_or_default();
    ledger.clamp();
    ledger
}

fn view(session: SessionId, row: LedgerRow) -> LedgerView {
    let (rev, doc, updated_ms) = row;
    LedgerView {
        session,
        rev,
        updated_ms,
        ledger: parse(&doc),
    }
}

pub(crate) async fn ledger(shared: &Shared, session: SessionId) -> Result<Reply, IpcError> {
    let found = blocking(&shared.store, move |store| {
        if session_exists(store, session)?.is_none() {
            return Ok(None);
        }
        Ok(Some(store.ledger(session)?.map(|row| view(session, row))))
    })
    .await
    .map_err(|err| store_error(&err))?;
    let Some(found) = found else {
        return Err(no_session(session));
    };
    Ok(Reply::Session {
        reply: SessionReply::Ledger(found),
    })
}

enum Patched {
    Missing,
    Refused(SessionError),
    Done(Box<LedgerView>, u32),
}

fn patch_once(
    store: &dyn Store,
    session: SessionId,
    rev: Option<u64>,
    patch: &LedgerPatch,
    at_ms: UnixMs,
) -> Result<Patched, StoreError> {
    if session_exists(store, session)?.is_none() {
        return Ok(Patched::Missing);
    }
    for _ in 0..ATTEMPTS {
        let (held, mut ledger) = match store.ledger(session)? {
            Some((held, doc, _)) => (Some(held), parse(&doc)),
            None => (None, Ledger::default()),
        };
        let current = held.unwrap_or(0);
        if rev.is_some_and(|expected| expected != current) {
            return Ok(Patched::Refused(SessionError::Stale { current }));
        }
        let dropped = match ledger.apply(patch) {
            Ok(dropped) => dropped,
            Err(err) => return Ok(Patched::Refused(SessionError::BadInput(err.to_string()))),
        };
        ledger.clamp();
        let doc = serde_json::to_string(&ledger)
            .map_err(|err| StoreError::InvalidData(err.to_string()))?;
        match store.put_ledger(session, held, &doc, at_ms)? {
            Ok(new_rev) => {
                return Ok(Patched::Done(
                    Box::new(LedgerView {
                        session,
                        rev: new_rev,
                        updated_ms: at_ms,
                        ledger,
                    }),
                    dropped,
                ));
            }
            Err(now) if rev.is_some() => {
                return Ok(Patched::Refused(SessionError::Stale { current: now }));
            }
            Err(_) => {}
        }
    }
    let current = store.ledger(session)?.map_or(0, |(rev, _, _)| rev);
    Ok(Patched::Refused(SessionError::Stale { current }))
}

pub(crate) async fn patch_ledger(
    shared: &Shared,
    session: SessionId,
    rev: Option<u64>,
    patch: LedgerPatch,
) -> Result<Reply, IpcError> {
    let at_ms = now_ms();
    let outcome = blocking(&shared.store, move |store| {
        patch_once(store, session, rev, &patch, at_ms)
    })
    .await
    .map_err(|err| store_error(&err))?;
    match outcome {
        Patched::Missing => Err(no_session(session)),
        Patched::Refused(err) => Ok(Reply::Session {
            reply: SessionReply::Refused(err),
        }),
        Patched::Done(view, dropped) => {
            let event = NewEvent {
                topic: Topic::session(session),
                kind: "ledger.changed".to_owned(),
                payload: serde_json::json!({ "session": session, "rev": view.rev }),
            };
            if let Err(err) = shared.hub.publish(event).await {
                tracing::warn!(%err, "ledger change event could not be published");
            }
            Ok(Reply::Session {
                reply: SessionReply::LedgerPatched {
                    view: *view,
                    dropped,
                },
            })
        }
    }
}

fn compact_at(store: &dyn Store, project: forge_core::ProjectId) -> Result<u8, StoreError> {
    let rows = store.settings_rows(project)?;
    let pick = |layer: i64| {
        rows.iter()
            .find(|(owner, key, _, _)| *owner == layer && key == COMPACT_AT_KEY)
            .and_then(|(_, _, json, _)| serde_json::from_str::<u64>(json).ok())
    };
    let value = pick(project.0).or_else(|| pick(0));
    Ok(value
        .and_then(|n| u8::try_from(n).ok())
        .map_or(DEFAULT_COMPACT_AT, |n| {
            n.clamp(MIN_COMPACT_AT, MAX_COMPACT_AT)
        }))
}

fn label<T: serde::Serialize>(value: &T) -> String {
    serde_json::to_value(value)
        .ok()
        .and_then(|v| v.as_str().map(str::to_owned))
        .unwrap_or_default()
}

fn context_view(store: &dyn Store, session: SessionId) -> Result<Option<ContextView>, StoreError> {
    let Some(row) = session_exists(store, session)? else {
        return Ok(None);
    };
    let rows = store.turns(session)?;
    let contexts = store.turn_contexts(session)?;
    let epoch = store.context_epoch(session)?;
    let latest = rows.last();
    let engine_kind = latest.map_or(row.settings.engine, |turn| turn.engine);
    let model = latest
        .and_then(|turn| turn.model.clone())
        .or_else(|| row.settings.model.clone());
    let agent = latest
        .and_then(|turn| turn.agent.clone())
        .or_else(|| row.settings.agent().cloned());
    let name = agent
        .as_ref()
        .map_or_else(|| label(&engine_kind), |agent| agent.as_str().to_owned());
    let engine = match &model {
        Some(model) => format!("{name} {}", model.as_str()),
        None => name,
    };
    let owner = window_owner(engine_kind, agent.as_ref(), model.as_ref());
    let window = kept_window(store, session, &owner)?
        .or_else(|| context_window(engine_kind, model.as_ref()).map(u64::from));
    let in_epoch: Vec<ContextTurn> = rows
        .iter()
        .filter(|turn| turn.n >= epoch)
        .map(|turn| ContextTurn {
            n: turn.n,
            context: contexts
                .iter()
                .find(|(n, _)| *n == turn.n)
                .and_then(|(_, tokens)| *tokens),
            input: turn.input_tokens,
            output: turn.output_tokens,
        })
        .collect();
    let skip = in_epoch.len().saturating_sub(CONTEXT_TURNS);
    let turns = in_epoch[skip..].to_vec();
    Ok(Some(ContextView {
        session,
        engine,
        window,
        used: turns.iter().rev().find_map(|turn| turn.context),
        epoch,
        turns,
        ledger_rev: store.ledger(session)?.map(|(rev, _, _)| rev),
        compact_at_pct: compact_at(store, row.session.project)?,
        compact_pending: store.peek_seed(session)?.is_some(),
    }))
}

pub(crate) async fn context(shared: &Shared, session: SessionId) -> Result<Reply, IpcError> {
    let found = blocking(&shared.store, move |store| context_view(store, session))
        .await
        .map_err(|err| store_error(&err))?;
    let Some(found) = found else {
        return Err(no_session(session));
    };
    Ok(Reply::Session {
        reply: SessionReply::Context(found),
    })
}
