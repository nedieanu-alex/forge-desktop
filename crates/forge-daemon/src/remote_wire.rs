use std::collections::{BTreeSet, HashMap};
use std::net::{IpAddr, Ipv4Addr, SocketAddr};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant};

use forge_core::ipc::{IpcError, IpcErrorCode, Reply};
use forge_core::ipc_remote::{
    DeviceId, DeviceRow, FileAccess, IfaceKind, InterfaceRow, Listening, PairingLinkText,
    PairingView, RemoteCall, RemoteConfig, RemoteMode, RemoteRefusal, RemoteReply, RemoteSettings,
    RemoteStatus, TOKEN_DAYS_MAX, TOKEN_DAYS_MIN,
};
use forge_core::surface::remote::{REMOTE_CHANGED, REMOTE_PERSON, changed_payload, check_hosts};
use forge_core::{NewEvent, SessionId, Topic, UnixMs, now_ms};
use forge_remote::RemoteError;
use forge_remote::net::{self, AddrKind, IpNet, PickRefusal};
use forge_remote::pairing::{PairRefusal, Pairing};
use forge_remote::server::{Backend, ListenSpec, Listener};
use forge_remote::tls::{self, TlsIdentity};
use forge_vault::{Vault, VaultError};

use crate::RemoteTest;
use crate::hub::blocking;
use crate::remote_link::DaemonBackend;
use crate::server::{Shared, store_error};

pub(crate) const TLS_ENTRY: &str = "forge-remote-tls";
pub(crate) const TLS_KIND: &str = "tls";
pub(crate) const TLS_CONSUMER: &str = "remote:tls";
const RECHECK: Duration = Duration::from_secs(30);
const SEEN_EVERY_MS: UnixMs = 60_000;
const SUBNET_KEY: &str = "remote.subnet";
const CONFIRM_TTL: Duration = Duration::from_secs(60);
pub(crate) const NETWORK_CHANGED: &str = "network changed — turn remote access on again here";

struct Live {
    listening: Listening,
    bound: Option<IpNet>,
    fingerprint: Option<String>,
    cert_until: Option<i64>,
    recheck: Option<tokio::task::AbortHandle>,
}

type Streams = Arc<Mutex<HashMap<DeviceId, usize>>>;

pub(crate) struct RemoteSlot {
    pub(crate) listener: tokio::sync::Mutex<Option<Listener>>,
    pub(crate) pairing: Arc<Mutex<Pairing>>,
    pub(crate) test: Option<RemoteTest>,
    pub(crate) rearm: tokio::sync::Mutex<()>,
    pub(crate) ifaces: Mutex<Option<Vec<net::Iface>>>,
    pub(crate) pending: Mutex<Vec<crate::remote_link::Pending>>,
    pub(crate) next_pending: std::sync::atomic::AtomicU64,
    pub(crate) changes: tokio::sync::watch::Sender<u64>,
    live: Mutex<Live>,
    streams: Streams,
    seen: Mutex<HashMap<DeviceId, UnixMs>>,
    expired: Mutex<Option<BTreeSet<DeviceId>>>,
}

pub(crate) struct StreamGuard {
    device: DeviceId,
    streams: Streams,
}

impl Drop for StreamGuard {
    fn drop(&mut self) {
        let mut streams = lock(&self.streams);
        if let Some(count) = streams.get_mut(&self.device) {
            *count = count.saturating_sub(1);
            if *count == 0 {
                streams.remove(&self.device);
            }
        }
    }
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

impl RemoteSlot {
    pub(crate) fn new(test: Option<RemoteTest>) -> Self {
        let mut pairing = Pairing::default();
        if let Some(ttl) = test.and_then(|test| test.pair_ttl) {
            pairing.ttl = ttl;
        }
        RemoteSlot {
            listener: tokio::sync::Mutex::new(None),
            pairing: Arc::new(Mutex::new(pairing)),
            test,
            rearm: tokio::sync::Mutex::new(()),
            ifaces: Mutex::new(None),
            pending: Mutex::new(Vec::new()),
            next_pending: std::sync::atomic::AtomicU64::new(0),
            changes: tokio::sync::watch::Sender::new(0),
            live: Mutex::new(Live {
                listening: Listening::Off,
                bound: None,
                fingerprint: None,
                cert_until: None,
                recheck: None,
            }),
            streams: Arc::default(),
            seen: Mutex::default(),
            expired: Mutex::default(),
        }
    }

    pub(crate) fn confirm_ttl(&self) -> Duration {
        self.test
            .and_then(|test| test.confirm_ttl)
            .unwrap_or(CONFIRM_TTL)
    }

    pub(crate) fn stream(&self, device: DeviceId) -> StreamGuard {
        *lock(&self.streams).entry(device).or_insert(0) += 1;
        StreamGuard {
            device,
            streams: Arc::clone(&self.streams),
        }
    }

    fn active(&self, device: DeviceId) -> bool {
        lock(&self.streams)
            .get(&device)
            .is_some_and(|count| *count > 0)
    }

    pub(crate) fn should_touch(&self, device: DeviceId, now: UnixMs) -> bool {
        let mut seen = lock(&self.seen);
        match seen.get(&device) {
            Some(last) if now.saturating_sub(*last) < SEEN_EVERY_MS => false,
            _ => {
                seen.insert(device, now);
                true
            }
        }
    }

    fn set(&self, listening: Listening, bound: Option<IpNet>, fingerprint: Option<String>) {
        let mut live = lock(&self.live);
        live.listening = listening;
        live.bound = bound;
        live.fingerprint = fingerprint;
        live.cert_until = None;
    }

    fn cert_due(&self, now_s: i64) -> bool {
        let early = i64::try_from(tls::RENEW_BEFORE.as_secs()).unwrap_or(0);
        lock(&self.live)
            .cert_until
            .is_some_and(|until| now_s >= until.saturating_sub(early))
    }
}

fn unavailable(reason: &str) -> RemoteRefusal {
    RemoteRefusal::Unavailable {
        reason: reason.to_owned(),
    }
}

fn waiting_word(refusal: &RemoteRefusal) -> String {
    match refusal {
        RemoteRefusal::NoInterface {
            mode: RemoteMode::Tailscale,
            ..
        } => "no Tailscale interface".to_owned(),
        RemoteRefusal::NoInterface { .. } => "no private network".to_owned(),
        RemoteRefusal::Several { .. } => "several interfaces; choose one".to_owned(),
        RemoteRefusal::PublicAddress { .. } => "only a public address".to_owned(),
        RemoteRefusal::PortBusy { port } => format!("port {port} is in use"),
        RemoteRefusal::BadHost { .. }
        | RemoteRefusal::TooManyDevices { .. }
        | RemoteRefusal::PairingLocked { .. }
        | RemoteRefusal::Off
        | RemoteRefusal::NotFound { .. }
        | RemoteRefusal::NotYet { .. }
        | RemoteRefusal::Unavailable { .. } => "could not start".to_owned(),
    }
}

pub(crate) fn pick_refusal(mode: RemoteMode, refusal: PickRefusal) -> RemoteRefusal {
    match refusal {
        PickRefusal::NoMatch { valid } => RemoteRefusal::NoInterface { mode, valid },
        PickRefusal::Several { valid } => RemoteRefusal::Several { valid },
        PickRefusal::Public { name } => RemoteRefusal::PublicAddress { interface: name },
    }
}

pub(crate) fn start_refusal(err: &RemoteError, port: u16) -> RemoteRefusal {
    match err {
        RemoteError::Listen(why) => {
            let why = why.to_lowercase();
            if why.contains("in use") || why.contains("usage of each socket") {
                RemoteRefusal::PortBusy { port }
            } else {
                unavailable("the listener could not start")
            }
        }
        RemoteError::NotBuilt => unavailable(forge_core::ipc_remote::NOT_BUILT),
        RemoteError::Interfaces(_) => unavailable("network interfaces could not be read"),
        RemoteError::Tls(_) => unavailable("the certificate could not be made"),
    }
}

fn choose(
    slot: &RemoteSlot,
    mode: RemoteMode,
    wanted: Option<&str>,
) -> Result<(String, IpNet), RemoteRefusal> {
    if let Some(all) = lock(&slot.ifaces).clone() {
        return net::pick(mode, wanted, &all).map_err(|refusal| pick_refusal(mode, refusal));
    }
    if slot.test.is_some() {
        return Ok((
            "loopback (test)".to_owned(),
            IpNet {
                addr: IpAddr::V4(Ipv4Addr::LOCALHOST),
                prefix: 8,
            },
        ));
    }
    let all = net::interfaces().map_err(|err| start_refusal(&err, 0))?;
    net::pick(mode, wanted, &all).map_err(|refusal| pick_refusal(mode, refusal))
}

pub(crate) fn stored_pem(vault: &Vault) -> Result<Option<forge_vault::Secret>, VaultError> {
    match vault.reveal(TLS_ENTRY, TLS_CONSUMER) {
        Ok(secret) => Ok(Some(secret)),
        Err(VaultError::NotFound { .. } | VaultError::NotAConsumer { .. }) => Ok(None),
        Err(err) => Err(err),
    }
}

pub(crate) fn save_pem(vault: &mut Vault, pem: &str) -> Result<(), VaultError> {
    let consumers = [TLS_CONSUMER.to_owned()];
    if vault.list().iter().any(|row| row.name == TLS_ENTRY) {
        vault.replace(TLS_ENTRY, pem)?;
        vault.set_consumers(TLS_ENTRY, &consumers)
    } else {
        vault.put(TLS_ENTRY, TLS_KIND, pem, &consumers)
    }
}

fn wanted_sans(hosts: &[String], ip: IpAddr) -> BTreeSet<String> {
    hosts
        .iter()
        .cloned()
        .chain(std::iter::once(ip.to_string()))
        .collect()
}

async fn identity(
    shared: &Shared,
    hosts: &[String],
    ip: IpAddr,
) -> Result<(TlsIdentity, bool), RemoteRefusal> {
    let want = wanted_sans(hosts, ip);
    let hosts = hosts.to_vec();
    crate::vault_wire::with_vault(shared, move |vault| {
        let stored = stored_pem(vault)?;
        if let Some(pem) = &stored
            && let Ok(id) = tls::from_pem(pem.expose())
            && tls::sans(&id).into_iter().collect::<BTreeSet<_>>() == want
            && !tls::renewal_due(&id)
        {
            return Ok(Ok((id, false)));
        }
        let id = match tls::generate(&hosts, ip) {
            Ok(id) => id,
            Err(err) => return Ok(Err(err)),
        };
        save_pem(vault, &tls::to_pem(&id))?;
        Ok(Ok((id, stored.is_some())))
    })
    .await
    .map_err(|err| {
        tracing::warn!(target: "forge::remote", error = %err.message, "the Vault could not hold the certificate");
        unavailable("the Vault could not hold the certificate")
    })?
    .map_err(|err| start_refusal(&err, 0))
}

async fn stop_listener(shared: &Shared) {
    let listener = shared.remote.listener.lock().await.take();
    if let Some(listener) = listener {
        listener.stop().await;
    }
}

async fn start(shared: &Shared, config: &RemoteConfig, bound: IpNet) -> Result<(), RemoteRefusal> {
    let Some(me) = shared.arc() else {
        return Err(unavailable("Forge is shutting down"));
    };
    let test = shared.remote.test;
    let tls_on = test.map_or(config.mode == RemoteMode::Lan, |test| test.tls);
    let mut renewed = false;
    let tls = if tls_on {
        match identity(shared, &config.hosts, bound.addr).await {
            Ok((id, fresh)) => {
                renewed = fresh;
                Some(id)
            }
            Err(refusal) => {
                shared.remote.set(
                    Listening::Waiting {
                        why: waiting_word(&refusal),
                    },
                    None,
                    None,
                );
                return Err(refusal);
            }
        }
    } else {
        None
    };
    let fingerprint = tls.as_ref().map(|id| id.fingerprint.clone());
    let cert_until = tls.as_ref().and_then(tls::validity).map(|(_, until)| until);
    let port = if test.is_some() { 0 } else { config.port };
    let spec = ListenSpec {
        addr: SocketAddr::new(bound.addr, port),
        bound,
        mode: config.mode,
        tls,
        hosts: config.hosts.clone(),
        abilities: config.abilities.clone(),
        token_days: config.token_days,
        test_loopback: test.is_some(),
    };
    let backend: Arc<dyn Backend> = Arc::new(DaemonBackend::new(&me));
    match Listener::start(spec, backend, Arc::clone(&shared.remote.pairing)).await {
        Ok(listener) => {
            *shared.remote.listener.lock().await = Some(listener);
            shared
                .remote
                .set(Listening::On { tls: tls_on }, Some(bound), fingerprint);
            lock(&shared.remote.live).cert_until = cert_until;
            if renewed {
                changed(shared, "certificate").await;
            }
            Ok(())
        }
        Err(err) => {
            tracing::warn!(target: "forge::remote", %err, "remote access could not start");
            let refusal = start_refusal(&err, config.port);
            shared.remote.set(
                Listening::Waiting {
                    why: waiting_word(&refusal),
                },
                None,
                None,
            );
            Err(refusal)
        }
    }
}

fn subnet_text(bound: &IpNet) -> String {
    let network = bound.network();
    format!("{}/{}", network.addr, network.prefix)
}

async fn remember_subnet(shared: &Shared, subnet: String) {
    if let Err(err) = blocking(&shared.store, move |s| s.kv_set(SUBNET_KEY, &subnet)).await {
        tracing::warn!(target: "forge::remote", %err, "the remote network could not be saved");
    }
}

pub(crate) async fn rearm(shared: &Shared) -> Result<(), RemoteRefusal> {
    let _turn = shared.remote.rearm.lock().await;
    rearm_locked(shared).await
}

async fn rearm_locked(shared: &Shared) -> Result<(), RemoteRefusal> {
    stop_listener(shared).await;
    lock(&shared.remote.pairing).stop();
    crate::remote_link::forget_pending(shared);
    let config = blocking(&shared.store, |s| s.remote_config())
        .await
        .map_err(|_| unavailable("the remote settings could not be read"))?;
    if config.mode == RemoteMode::Off {
        shared.remote.set(Listening::Off, None, None);
        return Ok(());
    }
    let bound = match choose(&shared.remote, config.mode, config.interface.as_deref()) {
        Ok((_, bound)) => bound,
        Err(refusal) => {
            shared.remote.set(
                Listening::Waiting {
                    why: waiting_word(&refusal),
                },
                None,
                None,
            );
            return Err(refusal);
        }
    };
    let here = subnet_text(&bound);
    match blocking(&shared.store, |s| s.kv_get(SUBNET_KEY)).await {
        Ok(Some(known)) if known != here => {
            shared.remote.set(
                Listening::Waiting {
                    why: NETWORK_CHANGED.to_owned(),
                },
                None,
                None,
            );
            return Err(unavailable(NETWORK_CHANGED));
        }
        Ok(Some(_)) => {}
        Ok(None) | Err(_) => remember_subnet(shared, here).await,
    }
    start(shared, &config, bound).await
}

pub(crate) async fn recheck(shared: &Shared) {
    let _turn = shared.remote.rearm.lock().await;
    let Ok(config) = blocking(&shared.store, |s| s.remote_config()).await else {
        return;
    };
    if config.mode == RemoteMode::Off {
        return;
    }
    let now = choose(&shared.remote, config.mode, config.interface.as_deref())
        .ok()
        .map(|(_, bound)| bound);
    let (was, before) = {
        let live = lock(&shared.remote.live);
        (live.bound, live.listening.clone())
    };
    if now == was {
        if shared.remote.cert_due(now_ms() / 1_000) {
            let _ = rearm_locked(shared).await;
        }
        return;
    }
    let _ = rearm_locked(shared).await;
    let (bound, after) = {
        let live = lock(&shared.remote.live);
        (live.bound, live.listening.clone())
    };
    if after == before && bound == was {
        return;
    }
    let network = matches!(&after, Listening::Waiting { why } if why == NETWORK_CHANGED);
    changed(shared, if network { "network" } else { "mode" }).await;
}

pub(crate) async fn tell_expired(shared: &Shared) {
    let Ok(devices) = blocking(&shared.store, |s| s.devices()).await else {
        return;
    };
    let now = now_ms();
    let fresh: Vec<DeviceId> = {
        let mut told = lock(&shared.remote.expired);
        let seeded = told.is_some();
        let told = told.get_or_insert_with(BTreeSet::new);
        devices
            .iter()
            .filter(|device| device.revoked_ms.is_none() && device.expires_ms <= now)
            .filter(|device| told.insert(device.id) && seeded)
            .map(|device| device.id)
            .collect()
    };
    if fresh.is_empty() {
        return;
    }
    if let Some(listener) = shared.remote.listener.lock().await.as_ref() {
        for device in &fresh {
            listener.kick(*device);
        }
    }
    changed(shared, "expired").await;
}

pub(crate) fn arm(shared: &Arc<Shared>) {
    let weak = Arc::downgrade(shared);
    let task = tokio::spawn(async move {
        if let Some(shared) = weak.upgrade() {
            tell_expired(&shared).await;
            if let Ok(config) = blocking(&shared.store, |s| s.remote_config()).await
                && config.mode != RemoteMode::Off
            {
                let _ = rearm(&shared).await;
            }
        }
        loop {
            tokio::time::sleep(RECHECK).await;
            let Some(shared) = weak.upgrade() else {
                return;
            };
            tell_expired(&shared).await;
            recheck(&shared).await;
        }
    });
    lock(&shared.remote.live).recheck = Some(task.abort_handle());
}

pub(crate) async fn stop(shared: &Shared) {
    if let Some(task) = lock(&shared.remote.live).recheck.take() {
        task.abort();
    }
    let _turn = shared.remote.rearm.lock().await;
    stop_listener(shared).await;
    lock(&shared.remote.pairing).stop();
    crate::remote_link::forget_pending(shared);
    shared.remote.set(Listening::Off, None, None);
}

pub(crate) async fn changed(shared: &Shared, change: &str) {
    shared
        .remote
        .changes
        .send_modify(|version| *version = version.wrapping_add(1));
    let Ok((config, devices)) =
        blocking(&shared.store, |s| Ok((s.remote_config()?, s.devices()?))).await
    else {
        return;
    };
    let now = now_ms();
    let live = devices.iter().filter(|device| device.live(now)).count();
    let event = NewEvent {
        topic: Topic::daemon(),
        kind: REMOTE_CHANGED.to_owned(),
        payload: changed_payload(change, config.mode, live),
    };
    if let Err(err) = shared.hub.publish(event).await {
        tracing::warn!(target: "forge::remote", %err, "remote.changed could not be published");
    }
}

async fn config(shared: &Shared) -> Result<RemoteConfig, IpcError> {
    blocking(&shared.store, |s| s.remote_config())
        .await
        .map_err(|err| store_error(&err))
}

async fn save(shared: &Shared, config: RemoteConfig) -> Result<(), IpcError> {
    blocking(&shared.store, move |s| s.set_remote_config(&config))
        .await
        .map_err(|err| store_error(&err))
}

pub(crate) async fn status(shared: &Shared) -> Result<RemoteStatus, IpcError> {
    let (config, devices) = blocking(&shared.store, |s| Ok((s.remote_config()?, s.devices()?)))
        .await
        .map_err(|err| store_error(&err))?;
    let now = now_ms();
    let listening = if config.mode == RemoteMode::Off {
        Listening::Off
    } else {
        lock(&shared.remote.live).listening.clone()
    };
    let devices = devices
        .into_iter()
        .filter(|device| device.live(now))
        .map(|device| DeviceRow {
            active: shared.remote.active(device.id),
            id: device.id,
            name: device.name,
            agent: device.agent,
            paired_ms: device.paired_ms,
            last_seen_ms: device.last_seen_ms,
            expires_ms: device.expires_ms,
        })
        .collect();
    Ok(RemoteStatus {
        mode: config.mode,
        listening,
        abilities: config.abilities,
        files: config.files,
        token_days: config.token_days,
        devices,
    })
}

fn unix_of(at: Instant) -> UnixMs {
    let now = Instant::now();
    let ahead = at.saturating_duration_since(now).as_millis();
    let behind = now.saturating_duration_since(at).as_millis();
    let ahead = UnixMs::try_from(ahead).unwrap_or(UnixMs::MAX / 2);
    let behind = UnixMs::try_from(behind).unwrap_or(UnixMs::MAX / 2);
    now_ms().saturating_add(ahead).saturating_sub(behind)
}

fn iface_kind(iface: &net::Iface) -> IfaceKind {
    if iface
        .nets
        .iter()
        .any(|ip| net::kind(ip.addr) == AddrKind::Tailnet)
    {
        IfaceKind::Tailnet
    } else if iface
        .nets
        .iter()
        .any(|ip| net::kind(ip.addr) == AddrKind::Lan)
    {
        IfaceKind::Lan
    } else {
        IfaceKind::Other
    }
}

async fn settings(shared: &Shared) -> Result<RemoteSettings, IpcError> {
    let config = config(shared).await?;
    let status = status(shared).await?;
    let interfaces = net::interfaces()
        .unwrap_or_default()
        .iter()
        .map(|iface| InterfaceRow {
            name: iface.name.clone(),
            addrs: iface.nets.iter().map(|ip| ip.addr.to_string()).collect(),
            kind: iface_kind(iface),
        })
        .collect();
    let url = shared
        .remote
        .listener
        .lock()
        .await
        .as_ref()
        .map(Listener::base_url);
    let fingerprint = lock(&shared.remote.live).fingerprint.clone();
    let pairing_until = lock(&shared.remote.pairing)
        .live_until(Instant::now())
        .map(unix_of);
    let now = now_ms();
    let pending = lock(&shared.remote.pending)
        .iter()
        .filter(|phone| phone.expires_ms > now)
        .map(crate::remote_link::Pending::row)
        .collect();
    Ok(RemoteSettings {
        config,
        status,
        interfaces,
        url,
        fingerprint,
        pairing_until,
        pending,
    })
}

async fn set_mode(
    shared: &Shared,
    mode: RemoteMode,
    interface: Option<String>,
    hosts: Option<Vec<String>>,
    port: Option<u16>,
) -> Result<RemoteReply, IpcError> {
    let mut next = config(shared).await?;
    let hosts = hosts.unwrap_or_else(|| next.hosts.clone());
    if let Err(refusal) = check_hosts(&hosts) {
        return Ok(RemoteReply::Refused(refusal));
    }
    let port = port.unwrap_or(next.port);
    if port < 1024 {
        return Ok(RemoteReply::Refused(unavailable(
            "a port is 1024 to 65535; choose another port",
        )));
    }
    let wanted = interface.or_else(|| next.interface.clone().filter(|_| next.mode == mode));
    let chosen = if mode == RemoteMode::Off {
        None
    } else {
        match choose(&shared.remote, mode, wanted.as_deref()) {
            Ok(found) => Some(found),
            Err(refusal) => return Ok(RemoteReply::Refused(refusal)),
        }
    };
    next.mode = mode;
    next.hosts = hosts;
    next.port = port;
    next.interface = chosen.as_ref().map(|(name, _)| name.clone()).or(wanted);
    let started = {
        let _turn = shared.remote.rearm.lock().await;
        save(shared, next).await?;
        if let Some((_, bound)) = &chosen {
            remember_subnet(shared, subnet_text(bound)).await;
        }
        rearm_locked(shared).await
    };
    changed(shared, "mode").await;
    if let Err(refusal @ RemoteRefusal::PortBusy { .. }) = started {
        return Ok(RemoteReply::Refused(refusal));
    }
    Ok(RemoteReply::Changed(status(shared).await?))
}

async fn set_abilities(
    shared: &Shared,
    abilities: forge_core::ipc_remote::AbilitySet,
    files: FileAccess,
    token_days: Option<u16>,
) -> Result<RemoteReply, IpcError> {
    if files != FileAccess::None {
        return Ok(RemoteReply::Refused(RemoteRefusal::NotYet {
            what: "file access from a phone".to_owned(),
        }));
    }
    if token_days.is_some_and(|days| !(TOKEN_DAYS_MIN..=TOKEN_DAYS_MAX).contains(&days)) {
        return Ok(RemoteReply::Refused(unavailable(
            "a phone stays paired 1 to 365 days",
        )));
    }
    let mut next = config(shared).await?;
    next.abilities = abilities.clone();
    next.files = files;
    next.token_days = token_days.unwrap_or(next.token_days);
    save(shared, next).await?;
    if let Some(listener) = shared.remote.listener.lock().await.as_ref() {
        listener.set_abilities(abilities);
    }
    changed(shared, "abilities").await;
    Ok(RemoteReply::Changed(status(shared).await?))
}

async fn pair(shared: &Shared) -> Result<RemoteReply, IpcError> {
    if config(shared).await?.mode == RemoteMode::Off {
        return Ok(RemoteReply::Refused(RemoteRefusal::Off));
    }
    let Some(base) = shared
        .remote
        .listener
        .lock()
        .await
        .as_ref()
        .map(Listener::base_url)
    else {
        return Ok(RemoteReply::Refused(unavailable(
            "remote access is not listening yet; check the interface and the port",
        )));
    };
    let now = Instant::now();
    let started = lock(&shared.remote.pairing).start(now);
    let reply = match started {
        Ok((code, expires)) => RemoteReply::Pairing(PairingView {
            link: PairingLinkText::new(format!("{}/pair#code={code}", base.trim_end_matches('/'))),
            expires_ms: unix_of(expires),
            fingerprint: lock(&shared.remote.live).fingerprint.clone(),
        }),
        Err(PairRefusal::Locked { until } | PairRefusal::PeerLocked { until }) => {
            RemoteReply::Refused(RemoteRefusal::PairingLocked {
                until_ms: unix_of(until),
            })
        }
        Err(
            PairRefusal::NoCode
            | PairRefusal::Expired
            | PairRefusal::Wrong
            | PairRefusal::TooMany { .. },
        ) => RemoteReply::Refused(unavailable("no pairing code could be made; try again")),
    };
    Ok(reply)
}

async fn revoke(shared: &Shared, device: DeviceId) -> Result<RemoteReply, IpcError> {
    let now = now_ms();
    let (revoked, devices) = blocking(&shared.store, move |s| {
        Ok((s.revoke_device(device, now)?, s.devices()?))
    })
    .await
    .map_err(|err| store_error(&err))?;
    if !revoked {
        let valid = devices
            .iter()
            .filter(|known| known.live(now))
            .map(|known| known.id)
            .collect();
        return Ok(RemoteReply::Refused(RemoteRefusal::NotFound {
            device,
            valid,
        }));
    }
    if let Some(listener) = shared.remote.listener.lock().await.as_ref() {
        listener.kick(device);
    }
    changed(shared, "revoked").await;
    Ok(RemoteReply::Revoked { device })
}

async fn confirm(shared: &Shared, pending: u64, allow: bool) -> Result<RemoteReply, IpcError> {
    let found = {
        let mut list = lock(&shared.remote.pending);
        list.iter()
            .position(|phone| phone.id == pending)
            .map(|at| list.remove(at))
    };
    let Some(phone) = found else {
        return Ok(RemoteReply::Refused(unavailable(
            "that phone is no longer waiting; pair it again",
        )));
    };
    phone.answer(allow);
    if !allow {
        changed(shared, "denied").await;
    }
    Ok(RemoteReply::Changed(status(shared).await?))
}

fn people_only(why: &str) -> IpcError {
    IpcError {
        code: IpcErrorCode::BadRequest,
        message: format!(
            "only people can do this{why}; remote access is changed in {REMOTE_PERSON}"
        ),
    }
}

pub(crate) async fn handle(
    shared: &Shared,
    actor: Option<SessionId>,
    call: RemoteCall,
) -> Result<Reply, IpcError> {
    if !matches!(call, RemoteCall::Status) {
        if actor.is_some() || crate::surface_wire::current_workflow().is_some() {
            return Err(people_only(""));
        }
        if crate::surface_wire::current_device().is_some() {
            return Err(people_only(", never from a phone"));
        }
        if shared.ui.driver().is_some() {
            return Err(people_only(" while no agent drives the window"));
        }
    }
    let reply = match call {
        RemoteCall::Status => RemoteReply::Status(status(shared).await?),
        RemoteCall::Settings => RemoteReply::Settings(Box::new(settings(shared).await?)),
        RemoteCall::SetMode {
            mode,
            interface,
            hosts,
            port,
        } => set_mode(shared, mode, interface, hosts, port).await?,
        RemoteCall::SetAbilities {
            abilities,
            files,
            token_days,
        } => set_abilities(shared, abilities, files, token_days).await?,
        RemoteCall::Pair => pair(shared).await?,
        RemoteCall::Revoke { device } => revoke(shared, device).await?,
        RemoteCall::Confirm { pending, allow } => confirm(shared, pending, allow).await?,
    };
    Ok(Reply::Remote { reply })
}
