use std::sync::{Arc, Mutex, PoisonError};

use forge_core::ipc::{IpcError, IpcErrorCode, Reply};
use forge_core::ipc_m8::{CallRefusal, Consumer, SecretKind, VaultCall, VaultName, VaultReply};
use forge_core::surface::vault::{HUB_CHANGED, PEOPLE_ONLY};
use forge_core::views_m8::VaultRow;
use forge_core::{NewEvent, SessionId, Topic};
use forge_vault::{MAX_VALUE_BYTES, Secret, Vault, VaultError};
use serde_json::{Value, json};

use crate::server::Shared;

const OTHER_KIND: &str = "other";

#[derive(Default)]
pub(crate) struct VaultSlot(Arc<Mutex<Option<Vault>>>);

pub(crate) async fn handle(
    shared: &Shared,
    actor: Option<SessionId>,
    call: VaultCall,
) -> Result<Reply, IpcError> {
    if let Some(refusal) = agent_refusal(actor, &call) {
        return Ok(answer(VaultReply::Refused(refusal)));
    }
    match call {
        VaultCall::List => {
            let rows = with_vault(shared, |vault| Ok(vault.list())).await?;
            let rows = rows.into_iter().filter_map(wire_row).collect();
            Ok(answer(VaultReply::Names(rows)))
        }
        VaultCall::Put {
            name,
            kind,
            value,
            consumers,
        } => {
            let kind = kind_text(kind);
            let consumers = consumer_texts(consumers);
            let hint = Some(kind.clone());
            let done = VaultReply::Saved { name: name.clone() };
            change(shared, &name, hint, done, move |vault, key| {
                vault.put(key, &kind, value.expose(), &consumers)
            })
            .await
        }
        VaultCall::Replace { name, value } => {
            let done = VaultReply::Saved { name: name.clone() };
            change(shared, &name, None, done, move |vault, key| {
                vault.replace(key, value.expose())
            })
            .await
        }
        VaultCall::SetConsumers { name, consumers } => {
            let consumers = consumer_texts(consumers);
            let done = VaultReply::Saved { name: name.clone() };
            change(shared, &name, None, done, move |vault, key| {
                vault.set_consumers(key, &consumers)
            })
            .await
        }
        VaultCall::Remove { name } => {
            let done = VaultReply::Removed { name: name.clone() };
            change(shared, &name, None, done, |vault, key| vault.remove(key)).await
        }
    }
}

fn answer(reply: VaultReply) -> Reply {
    Reply::Vault { reply }
}

fn agent_refusal(actor: Option<SessionId>, call: &VaultCall) -> Option<CallRefusal> {
    actor?;
    match call {
        VaultCall::List => None,
        VaultCall::Put { .. }
        | VaultCall::Replace { .. }
        | VaultCall::SetConsumers { .. }
        | VaultCall::Remove { .. } => Some(CallRefusal::PeopleOnly {
            why: PEOPLE_ONLY.to_owned(),
        }),
    }
}

async fn change<F>(
    shared: &Shared,
    name: &VaultName,
    kind_hint: Option<String>,
    done: VaultReply,
    work: F,
) -> Result<Reply, IpcError>
where
    F: FnOnce(&mut Vault, &str) -> Result<(), VaultError> + Send + 'static,
{
    let key = name.as_str().to_owned();
    let outcome = with_vault(shared, move |vault| {
        let kind = kind_hint
            .or_else(|| kind_of(vault, &key))
            .unwrap_or_else(|| OTHER_KIND.to_owned());
        match work(vault, &key) {
            Ok(()) => Ok(Ok(kind)),
            Err(err) => match refusal_of(&err) {
                Some(refusal) => Ok(Err(refusal)),
                None => Err(err),
            },
        }
    })
    .await?;
    match outcome {
        Ok(kind) => {
            announce(shared, name.as_str(), &kind).await;
            Ok(answer(done))
        }
        Err(refusal) => Ok(answer(VaultReply::Refused(refusal))),
    }
}

async fn announce(shared: &Shared, name: &str, kind: &str) {
    let event = NewEvent {
        topic: Topic::daemon(),
        kind: HUB_CHANGED.into(),
        payload: json!({ "name": name, "kind": kind }),
    };
    if let Err(err) = shared.hub.publish(event).await {
        tracing::warn!(%err, "a Vault change event could not be published");
    }
}

fn kind_of(vault: &Vault, name: &str) -> Option<String> {
    vault
        .list()
        .into_iter()
        .find(|row| row.name == name)
        .map(|row| row.kind)
}

fn kind_text(kind: SecretKind) -> String {
    serde_json::to_value(kind)
        .ok()
        .and_then(|value| value.as_str().map(str::to_owned))
        .unwrap_or_else(|| OTHER_KIND.to_owned())
}

fn consumer_texts(consumers: Vec<Consumer>) -> Vec<String> {
    consumers.into_iter().map(String::from).collect()
}

fn wire_row(row: forge_vault::VaultRow) -> Option<VaultRow> {
    Some(VaultRow {
        name: VaultName::try_from(row.name).ok()?,
        kind: serde_json::from_value(Value::String(row.kind)).unwrap_or(SecretKind::Other),
        consumers: row
            .consumers
            .into_iter()
            .filter_map(|consumer| Consumer::try_from(consumer).ok())
            .collect(),
        set_ms: row.updated_ms,
        last_used_ms: row.last_used_ms,
    })
}

fn refusal_of(err: &VaultError) -> Option<CallRefusal> {
    let invalid = |field: &str| CallRefusal::Invalid {
        field: field.to_owned(),
        why: err.to_string(),
    };
    match err {
        VaultError::NotFound { name } => Some(CallRefusal::NotFound {
            what: format!("the secret {name}"),
        }),
        VaultError::NameTaken { name } => Some(CallRefusal::Exists {
            what: format!("a secret named {name}"),
        }),
        VaultError::BadName => Some(invalid("name")),
        VaultError::BadKind => Some(invalid("kind")),
        VaultError::BadConsumer => Some(invalid("consumers")),
        VaultError::EmptyValue => Some(invalid("value")),
        VaultError::ValueTooLarge => Some(CallRefusal::TooLarge {
            what: "the value".to_owned(),
            max_bytes: MAX_VALUE_BYTES as u64,
        }),
        VaultError::Full => Some(CallRefusal::Failed {
            what: "adding the secret".to_owned(),
            detail: err.to_string(),
        }),
        _ => None,
    }
}

fn vault_error(err: &VaultError) -> IpcError {
    let code = match err {
        VaultError::NotFound { .. }
        | VaultError::NameTaken { .. }
        | VaultError::BadName
        | VaultError::BadKind
        | VaultError::BadConsumer
        | VaultError::Full
        | VaultError::ValueTooLarge
        | VaultError::EmptyValue
        | VaultError::NotAConsumer { .. } => IpcErrorCode::BadInput,
        _ => IpcErrorCode::Internal,
    };
    IpcError {
        code,
        message: err.to_string(),
    }
}

pub(crate) async fn with_vault<T, F>(shared: &Shared, work: F) -> Result<T, IpcError>
where
    T: Send + 'static,
    F: FnOnce(&mut Vault) -> Result<T, VaultError> + Send + 'static,
{
    let dir = shared.data.vault_dir().map_err(|err| IpcError {
        code: IpcErrorCode::Internal,
        message: err.to_string(),
    })?;
    let slot = Arc::clone(&shared.vault.0);
    tokio::task::spawn_blocking(move || {
        let mut guard = slot.lock().unwrap_or_else(PoisonError::into_inner);
        let vault = match guard.take() {
            Some(vault) => vault,
            None => Vault::open(&dir)?,
        };
        work(guard.insert(vault))
    })
    .await
    .map_err(|err| IpcError {
        code: IpcErrorCode::Internal,
        message: format!("the Vault task failed: {err}"),
    })?
    .map_err(|err| vault_error(&err))
}

pub(crate) fn is_closed(shared: &Shared) -> bool {
    shared
        .vault
        .0
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .is_none()
}

pub(crate) fn close(shared: &Shared) {
    shared
        .vault
        .0
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .take();
}

pub(crate) async fn reveal_env(
    shared: &Shared,
    consumer: &Consumer,
    names: &[VaultName],
) -> Result<Vec<(String, Secret)>, IpcError> {
    if names.is_empty() {
        return Ok(Vec::new());
    }
    let consumer = String::from(consumer.clone());
    let names: Vec<String> = names.iter().map(|name| name.as_str().to_owned()).collect();
    with_vault(shared, move |vault| reveal_all(vault, &consumer, names)).await
}

fn reveal_all(
    vault: &mut Vault,
    consumer: &str,
    names: Vec<String>,
) -> Result<Vec<(String, Secret)>, VaultError> {
    let mut revealed = Vec::with_capacity(names.len());
    for name in names {
        let secret = vault.reveal(&name, consumer)?;
        revealed.push((name, secret));
    }
    for (name, _) in &revealed {
        vault.touch_used(name)?;
    }
    Ok(revealed)
}
