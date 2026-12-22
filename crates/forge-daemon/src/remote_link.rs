use std::sync::{Arc, Weak};

use forge_core::ipc_remote::{
    Ability, AbilitySet, DEVICE_AGENT_MAX, DEVICE_NAME_MAX, DeviceId, DeviceRecord, MAX_DEVICES,
    NewDevice, PendingPhone, RemoteMode, RemoteRefusal,
};
use forge_core::remote_policy;
use forge_core::surface::approval::ApprovalId;
use forge_core::surface::plugins::redact_secrets;
use forge_core::surface::remote::teach;
use forge_core::surface::{ActOutcome, ReadOutcome, SurfaceError, SurfaceErrorCode, catalogue};
use forge_core::{Event, EventSeq, UnixMs, now_ms};
use forge_remote::server::{Backend, DeviceCtx, EventLine};
use forge_store::StoreError;
use futures_util::future::BoxFuture;
use futures_util::stream::BoxStream;
use serde_json::Value;

use crate::BusyGuard;
use crate::approvals::WatchGuard;
use crate::hub::{Subscription, blocking};
use crate::remote_wire::StreamGuard;
use crate::server::Shared;
use crate::surface_wire::{DeviceCaller, act_as_device, decide_as_device, read_as_device};

const DAY_MS: i64 = 86_400_000;
const PENDING_MAX: usize = 3;

pub(crate) struct Pending {
    pub(crate) id: u64,
    pub(crate) name: String,
    pub(crate) agent: String,
    pub(crate) asked_ms: UnixMs,
    pub(crate) expires_ms: UnixMs,
    answer: tokio::sync::oneshot::Sender<bool>,
}

impl Pending {
    pub(crate) fn row(&self) -> PendingPhone {
        PendingPhone {
            id: self.id,
            name: self.name.clone(),
            agent: self.agent.clone(),
            asked_ms: self.asked_ms,
            expires_ms: self.expires_ms,
        }
    }

    pub(crate) fn answer(self, allow: bool) {
        let _ = self.answer.send(allow);
    }
}

struct PendingGuard {
    shared: Arc<Shared>,
    id: u64,
}

impl Drop for PendingGuard {
    fn drop(&mut self) {
        lock_pending(&self.shared).retain(|phone| phone.id != self.id);
    }
}

fn lock_pending(shared: &Shared) -> std::sync::MutexGuard<'_, Vec<Pending>> {
    shared
        .remote
        .pending
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
}

pub(crate) fn forget_pending(shared: &Shared) {
    lock_pending(shared).clear();
}

async fn person_allows(
    shared: &Arc<Shared>,
    name: &str,
    agent: &str,
) -> Result<PendingGuard, SurfaceError> {
    let wait = shared.remote.confirm_ttl();
    let asked_ms = now_ms();
    let wait_ms = UnixMs::try_from(wait.as_millis()).unwrap_or(UnixMs::MAX / 4);
    let (answer, decided) = tokio::sync::oneshot::channel();
    let id = shared
        .remote
        .next_pending
        .fetch_add(1, std::sync::atomic::Ordering::SeqCst)
        .saturating_add(1);
    {
        let mut list = lock_pending(shared);
        list.retain(|phone| phone.expires_ms > asked_ms);
        if list.len() >= PENDING_MAX {
            return Err(refused(
                SurfaceErrorCode::Busy,
                "other phones are waiting for the computer to allow them; try again in a minute",
            ));
        }
        list.push(Pending {
            id,
            name: name.to_owned(),
            agent: agent.to_owned(),
            asked_ms,
            expires_ms: asked_ms.saturating_add(wait_ms),
            answer,
        });
    }
    let guard = PendingGuard {
        shared: Arc::clone(shared),
        id,
    };
    crate::remote_wire::changed(shared, "pending").await;
    match tokio::time::timeout(wait, decided).await {
        Ok(Ok(true)) => Ok(guard),
        _ => {
            drop(guard);
            Err(refused(
                SurfaceErrorCode::NotAllowed,
                "the computer did not allow this phone; show a new code and press Allow on the computer",
            ))
        }
    }
}

pub(crate) struct DaemonBackend(Weak<Shared>);

impl DaemonBackend {
    pub(crate) fn new(shared: &Arc<Shared>) -> Self {
        DaemonBackend(Arc::downgrade(shared))
    }

    fn shared(&self) -> Result<Arc<Shared>, SurfaceError> {
        self.0.upgrade().ok_or_else(gone)
    }
}

fn gone() -> SurfaceError {
    SurfaceError {
        code: SurfaceErrorCode::Unavailable,
        message: "Forge is shutting down".to_owned(),
        valid: Vec::new(),
        example: None,
        next: None,
    }
}

fn refused(code: SurfaceErrorCode, message: &str) -> SurfaceError {
    SurfaceError {
        code,
        message: message.to_owned(),
        ..gone()
    }
}

fn internal(err: &StoreError) -> SurfaceError {
    refused(SurfaceErrorCode::Internal, &err.to_string())
}

pub(crate) fn clean(text: &str, max_chars: usize) -> String {
    let kept: String = text
        .chars()
        .filter(|c| {
            !c.is_control()
                && !matches!(
                    c,
                    '\u{200B}'..='\u{200F}'
                        | '\u{2028}'..='\u{202E}'
                        | '\u{2066}'..='\u{2069}'
                        | '\u{FEFF}'
                )
        })
        .take(max_chars)
        .collect();
    kept.trim().to_owned()
}

pub(crate) async fn caller(shared: &Shared, who: DeviceCtx) -> Result<DeviceCaller, SurfaceError> {
    let id = who.device;
    let (config, device) = blocking(&shared.store, move |s| {
        Ok((s.remote_config()?, s.device(id)?))
    })
    .await
    .map_err(|err| internal(&err))?;
    if config.mode == RemoteMode::Off {
        return Err(teach(&RemoteRefusal::Off, now_ms()));
    }
    if !device.is_some_and(|device| device.live(now_ms())) {
        return Err(refused(
            SurfaceErrorCode::NotAllowed,
            "this phone is no longer paired; pair it again from the desktop",
        ));
    }
    let abilities: AbilitySet = who
        .abilities
        .iter()
        .filter(|ability| config.abilities.contains(*ability))
        .collect();
    Ok(DeviceCaller {
        device: who.device,
        abilities,
    })
}

pub(crate) fn event_line(event: &Event, abilities: &AbilitySet) -> Option<EventLine> {
    let ability = remote_policy::hub_event_ability(&event.kind)?;
    if !abilities.contains(ability) {
        return None;
    }
    let spec = catalogue()
        .events
        .iter()
        .find(|spec| spec.hub_kind == event.kind)?;
    let line = (spec.render)(event)?;
    Some(EventLine {
        seq: event.seq.0,
        kind: spec.topic.to_owned(),
        topic: event.topic.as_str().to_owned(),
        line: redact_secrets(&line),
    })
}

struct Open {
    subscription: Subscription,
    abilities: AbilitySet,
    shared: Weak<Shared>,
    asked: DeviceCtx,
    changes: tokio::sync::watch::Receiver<u64>,
    _busy: BusyGuard,
    _stream: StreamGuard,
    watch: Option<WatchGuard>,
}

pub(crate) const REPLAY_MAX: u64 = 500;

pub(crate) fn replay_start(after: Option<u64>, last: Option<EventSeq>) -> Option<EventSeq> {
    match (after, last) {
        (Some(after), Some(last)) => Some(EventSeq(
            after.min(last.0).max(last.0.saturating_sub(REPLAY_MAX)),
        )),
        (_, last) => last,
    }
}

impl Open {
    async fn still_allowed(&mut self) -> bool {
        let Some(shared) = self.shared.upgrade() else {
            return false;
        };
        match caller(&shared, self.asked.clone()).await {
            Ok(now) => {
                if !now.abilities.contains(Ability::Approve) {
                    self.watch = None;
                }
                self.abilities = now.abilities;
                true
            }
            Err(_) => false,
        }
    }
}

async fn open(
    shared: Arc<Shared>,
    asked: DeviceCtx,
    after: Option<u64>,
) -> Result<BoxStream<'static, EventLine>, SurfaceError> {
    let who = caller(&shared, asked.clone()).await?;
    let last: Option<EventSeq> = blocking(&shared.store, |s| s.last_event_seq())
        .await
        .map_err(|err| internal(&err))?;
    let subscription = shared
        .hub
        .subscribe(replay_start(after, last), None)
        .await
        .map_err(|err| internal(&err))?;
    let open = Open {
        subscription,
        shared: Arc::downgrade(&shared),
        asked,
        changes: shared.remote.changes.subscribe(),
        _busy: shared.busy.guard(),
        _stream: shared.remote.stream(who.device),
        watch: who
            .abilities
            .contains(Ability::Approve)
            .then(|| shared.approvals.watch()),
        abilities: who.abilities,
    };
    let lines = futures_util::stream::unfold(open, |mut open| async move {
        loop {
            tokio::select! {
                moved = open.changes.changed() => {
                    if moved.is_err() || !open.still_allowed().await {
                        return None;
                    }
                }
                next = open.subscription.next() => match next {
                    Some(Ok(event)) => {
                        if let Some(line) = event_line(&event, &open.abilities) {
                            return Some((line, open));
                        }
                    }
                    Some(Err(err)) => {
                        tracing::warn!(target: "forge::remote", %err, "a phone's event stream ended");
                        return None;
                    }
                    None => return None,
                },
            }
        }
    });
    Ok(Box::pin(lines))
}

async fn pair_device(
    shared: Arc<Shared>,
    name: String,
    agent: String,
    token_sha: String,
) -> Result<DeviceRecord, SurfaceError> {
    let config = blocking(&shared.store, |s| s.remote_config())
        .await
        .map_err(|err| internal(&err))?;
    if config.mode == RemoteMode::Off {
        return Err(teach(&RemoteRefusal::Off, now_ms()));
    }
    let name = match clean(&name, DEVICE_NAME_MAX) {
        name if name.is_empty() => "Phone".to_owned(),
        name => name,
    };
    let agent = clean(&agent, DEVICE_AGENT_MAX);
    let _allowed = person_allows(&shared, &name, &agent).await?;
    let paired_ms = now_ms();
    let device = NewDevice {
        name,
        agent,
        token_sha,
        paired_ms,
        expires_ms: paired_ms.saturating_add(i64::from(config.token_days) * DAY_MS),
    };
    let record = blocking(&shared.store, move |s| s.add_device(&device))
        .await
        .map_err(|err| match err {
            StoreError::Full { .. } => teach(
                &RemoteRefusal::TooManyDevices { max: MAX_DEVICES },
                paired_ms,
            ),
            other => internal(&other),
        })?;
    crate::remote_wire::changed(&shared, "paired").await;
    Ok(record)
}

impl Backend for DaemonBackend {
    fn read(
        &self,
        who: DeviceCtx,
        id: String,
        params: Value,
    ) -> BoxFuture<'static, Result<ReadOutcome, SurfaceError>> {
        let shared = self.shared();
        Box::pin(async move {
            let shared = shared?;
            let who = caller(&shared, who).await?;
            read_as_device(&shared, who, &id, params).await
        })
    }

    fn act(
        &self,
        who: DeviceCtx,
        id: String,
        input: Value,
    ) -> BoxFuture<'static, Result<ActOutcome, SurfaceError>> {
        let shared = self.shared();
        Box::pin(async move {
            let shared = shared?;
            let who = caller(&shared, who).await?;
            act_as_device(&shared, who, &id, input).await
        })
    }

    fn decide(
        &self,
        who: DeviceCtx,
        approval: ApprovalId,
        allow: bool,
    ) -> BoxFuture<'static, Result<String, SurfaceError>> {
        let shared = self.shared();
        Box::pin(async move {
            let shared = shared?;
            let who = caller(&shared, who).await?;
            decide_as_device(&shared, who, approval, allow).await
        })
    }

    fn events(
        &self,
        who: DeviceCtx,
        after: Option<u64>,
    ) -> BoxFuture<'static, Result<BoxStream<'static, EventLine>, SurfaceError>> {
        let shared = self.shared();
        Box::pin(async move { open(shared?, who, after).await })
    }

    fn device(&self, id: DeviceId) -> BoxFuture<'static, Option<DeviceRecord>> {
        let shared = self.shared();
        Box::pin(async move {
            let shared = shared.ok()?;
            let record = blocking(&shared.store, move |s| s.device(id))
                .await
                .ok()
                .flatten()?;
            if record.revoked_ms.is_none() && !record.live(now_ms()) {
                crate::remote_wire::tell_expired(&shared).await;
            }
            record.live(now_ms()).then_some(record)
        })
    }

    fn pair(
        &self,
        name: String,
        agent: String,
        token_sha: String,
    ) -> BoxFuture<'static, Result<DeviceRecord, SurfaceError>> {
        let shared = self.shared();
        Box::pin(async move { pair_device(shared?, name, agent, token_sha).await })
    }

    fn seen(&self, id: DeviceId, now_ms: UnixMs) {
        let Ok(shared) = self.shared() else {
            return;
        };
        if !shared.remote.should_touch(id, now_ms) {
            return;
        }
        let Ok(runtime) = tokio::runtime::Handle::try_current() else {
            return;
        };
        runtime.spawn(async move {
            if let Err(err) = blocking(&shared.store, move |s| s.touch_device(id, now_ms)).await {
                tracing::warn!(target: "forge::remote", %err, device = id.0, "last seen could not be saved");
            }
        });
    }

    fn forget(&self, id: DeviceId) -> BoxFuture<'static, Result<(), SurfaceError>> {
        let shared = self.shared();
        Box::pin(async move {
            let shared = shared?;
            let now = now_ms();
            blocking(&shared.store, move |s| s.revoke_device(id, now))
                .await
                .map_err(|err| internal(&err))?;
            crate::remote_wire::changed(&shared, "forgotten").await;
            Ok(())
        })
    }
}
