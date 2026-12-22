use std::collections::HashMap;
use std::convert::Infallible;
use std::net::{IpAddr, SocketAddr};
use std::pin::Pin;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError, RwLock};
use std::task::{Context, Poll};
use std::time::{Duration, Instant};

use forge_core::UnixMs;
use forge_core::ipc_remote::{Ability, AbilitySet, DeviceId, DeviceRecord, HOSTS_MAX, RemoteMode};
use forge_core::remote_policy;
use forge_core::surface::approval::ApprovalId;
use forge_core::surface::{ActOutcome, ReadOutcome, SurfaceError, SurfaceErrorCode};
use futures_util::StreamExt;
use futures_util::future::BoxFuture;
use futures_util::stream::BoxStream;
use http_body_util::combinators::UnsyncBoxBody;
use http_body_util::{BodyExt, Full, LengthLimitError, Limited, StreamBody};
use hyper::body::{Bytes, Frame, Incoming};
use hyper::header::{self, HeaderMap, HeaderName, HeaderValue};
use hyper::{Method, Request, Response, StatusCode};
use hyper_util::rt::{TokioIo, TokioTimer};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use tokio::io::{AsyncRead, AsyncWrite, ReadBuf};
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::{broadcast, watch};
use tokio_rustls::TlsAcceptor;
use zeroize::Zeroizing;

use crate::RemoteError;
use crate::guard::{self, LimitKey, Limits, Origins};
use crate::net::{self, IpNet};
use crate::pairing::{PairRefusal, Pairing};
use crate::tls::TlsIdentity;
use crate::{assets, tls, token};

#[derive(Debug, Clone)]
pub struct DeviceCtx {
    pub device: DeviceId,
    pub abilities: AbilitySet,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EventLine {
    pub seq: u64,
    pub kind: String,
    pub topic: String,
    pub line: String,
}

pub trait Backend: Send + Sync + 'static {
    fn read(
        &self,
        who: DeviceCtx,
        id: String,
        params: Value,
    ) -> BoxFuture<'static, Result<ReadOutcome, SurfaceError>>;
    fn act(
        &self,
        who: DeviceCtx,
        id: String,
        input: Value,
    ) -> BoxFuture<'static, Result<ActOutcome, SurfaceError>>;
    fn decide(
        &self,
        who: DeviceCtx,
        approval: ApprovalId,
        allow: bool,
    ) -> BoxFuture<'static, Result<String, SurfaceError>>;
    fn events(
        &self,
        who: DeviceCtx,
        after: Option<u64>,
    ) -> BoxFuture<'static, Result<BoxStream<'static, EventLine>, SurfaceError>>;
    fn device(&self, id: DeviceId) -> BoxFuture<'static, Option<DeviceRecord>>;
    fn pair(
        &self,
        name: String,
        agent: String,
        token_sha: String,
    ) -> BoxFuture<'static, Result<DeviceRecord, SurfaceError>>;
    fn seen(&self, id: DeviceId, now_ms: UnixMs);
    fn forget(&self, id: DeviceId) -> BoxFuture<'static, Result<(), SurfaceError>>;
}

pub struct ListenSpec {
    pub addr: SocketAddr,
    pub bound: IpNet,
    pub mode: RemoteMode,
    pub tls: Option<TlsIdentity>,
    pub hosts: Vec<String>,
    pub abilities: AbilitySet,
    pub token_days: u16,
    pub test_loopback: bool,
}

pub const BODY_MAX: usize = 64 * 1024;
pub const HEAD_MAX: usize = 16 * 1024;
pub const CONNS_MAX: usize = 32;
pub const CONNS_PER_PEER: usize = 8;
pub const STREAMS_PER_DEVICE: usize = 2;
pub const CSRF_HEADER: &str = "x-forge-csrf";
const HEADERS_MAX: usize = 64;
const ID_CHARS_MAX: usize = 128;
const CSRF_BYTES: usize = 32;
const SEEN_EVERY: Duration = Duration::from_secs(60);
const BODY_TIMEOUT: Duration = Duration::from_secs(10);
const LOG: &str = "forge::remote";
const PAIR_NEXT: &str = "Settings › Remote access › Pair a phone";

type Body = UnsyncBoxBody<Bytes, Infallible>;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Tuning {
    pub header_timeout: Duration,
    pub handshake_timeout: Duration,
    pub idle_timeout: Duration,
    pub heartbeat: Duration,
    pub conns_max: usize,
    pub conns_per_peer: usize,
}

impl Default for Tuning {
    fn default() -> Self {
        Tuning {
            header_timeout: Duration::from_secs(10),
            handshake_timeout: Duration::from_secs(10),
            idle_timeout: Duration::from_secs(60),
            heartbeat: Duration::from_secs(25),
            conns_max: CONNS_MAX,
            conns_per_peer: CONNS_PER_PEER,
        }
    }
}

struct State {
    mode: RemoteMode,
    bound: IpNet,
    test_loopback: bool,
    tls: bool,
    origins: Origins,
    tuning: Tuning,
    backend: Arc<dyn Backend>,
    pairing: Arc<Mutex<Pairing>>,
    abilities: RwLock<AbilitySet>,
    limits: Mutex<Limits>,
    csrf: Mutex<HashMap<DeviceId, Zeroizing<String>>>,
    seen: Mutex<HashMap<DeviceId, Instant>>,
    streams: Mutex<HashMap<DeviceId, usize>>,
    conns: Mutex<HashMap<IpAddr, usize>>,
    kicks: broadcast::Sender<DeviceId>,
    shutdown: watch::Receiver<bool>,
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

impl State {
    fn abilities(&self) -> AbilitySet {
        self.abilities
            .read()
            .unwrap_or_else(PoisonError::into_inner)
            .clone()
    }

    fn peer_ok(&self, peer: IpAddr) -> bool {
        if self.test_loopback {
            return peer.is_loopback();
        }
        net::peer_allowed(self.mode, &self.bound, peer)
    }

    fn mark_seen(&self, device: DeviceId) {
        let now = Instant::now();
        let due = {
            let mut seen = lock(&self.seen);
            match seen.get(&device) {
                Some(at) if now.saturating_duration_since(*at) < SEEN_EVERY => false,
                _ => {
                    seen.insert(device, now);
                    true
                }
            }
        };
        if due {
            self.backend.seen(device, forge_core::now_ms());
        }
    }

    async fn still_live(&self, device: DeviceId) -> bool {
        self.backend
            .device(device)
            .await
            .is_some_and(|record| record.id == device && record.live(forge_core::now_ms()))
    }

    fn csrf_for(&self, device: DeviceId) -> Result<Zeroizing<String>, RemoteError> {
        let mut csrf = lock(&self.csrf);
        if let Some(known) = csrf.get(&device) {
            return Ok(known.clone());
        }
        let fresh = token::random_text(CSRF_BYTES)?;
        csrf.insert(device, fresh.clone());
        Ok(fresh)
    }

    fn frame(&self, event: &EventLine) -> Option<Bytes> {
        let ability = remote_policy::event_ability(&event.kind)
            .or_else(|| remote_policy::hub_event_ability(&event.kind))?;
        if !self.abilities().contains(ability) {
            return None;
        }
        let data = serde_json::to_string(&json!({
            "topic": event.topic,
            "kind": event.kind,
            "line": event.line,
        }))
        .ok()?;
        Some(Bytes::from(format!("id: {}\ndata: {data}\n\n", event.seq)))
    }
}

struct Slot<K: std::hash::Hash + Eq + Copy> {
    state: Arc<State>,
    key: K,
    pick: fn(&State) -> &Mutex<HashMap<K, usize>>,
}

impl<K: std::hash::Hash + Eq + Copy> Slot<K> {
    fn take(
        state: &Arc<State>,
        key: K,
        pick: fn(&State) -> &Mutex<HashMap<K, usize>>,
        total_max: usize,
        each_max: usize,
    ) -> Option<Self> {
        let mut held = lock(pick(state));
        let total: usize = held.values().sum();
        let mine = held.get(&key).copied().unwrap_or(0);
        if total >= total_max || mine >= each_max {
            return None;
        }
        *held.entry(key).or_insert(0) += 1;
        Some(Slot {
            state: state.clone(),
            key,
            pick,
        })
    }
}

impl<K: std::hash::Hash + Eq + Copy> Drop for Slot<K> {
    fn drop(&mut self) {
        let mut held = lock((self.pick)(&self.state));
        if let Some(count) = held.get_mut(&self.key) {
            *count = count.saturating_sub(1);
            if *count == 0 {
                held.remove(&self.key);
            }
        }
    }
}

pub struct Listener {
    addr: SocketAddr,
    base_url: String,
    state: Arc<State>,
    shutdown: watch::Sender<bool>,
    task: tokio::task::JoinHandle<()>,
}

impl std::fmt::Debug for Listener {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Listener")
            .field("addr", &self.addr)
            .field("tls", &self.state.tls)
            .finish_non_exhaustive()
    }
}

fn listen_err(text: impl Into<String>) -> RemoteError {
    RemoteError::Listen(text.into())
}

fn check_spec(spec: &ListenSpec) -> Result<(), RemoteError> {
    let ip = net::canonical(spec.addr.ip());
    if spec.mode == RemoteMode::Off {
        return Err(listen_err("remote access is off"));
    }
    if ip.is_unspecified() {
        return Err(listen_err("remote access never listens on every interface"));
    }
    if ip != net::canonical(spec.bound.addr) {
        return Err(listen_err(
            "the listen address is not the chosen interface's address",
        ));
    }
    let allowed = if spec.test_loopback {
        ip.is_loopback()
    } else {
        net::bindable(spec.mode, ip) && spec.addr.port() >= 1024
    };
    if !allowed {
        return Err(listen_err(format!(
            "{:?} addresses are never used for {} remote access",
            net::kind(ip),
            spec.mode.as_str()
        )));
    }
    if spec.hosts.len() > HOSTS_MAX
        || spec
            .hosts
            .iter()
            .any(|host| !guard::valid_host_name(&host.to_ascii_lowercase()))
    {
        return Err(listen_err(format!(
            "host names must be at most {HOSTS_MAX} plain DNS names"
        )));
    }
    if spec.mode == RemoteMode::Lan && spec.tls.is_none() && !spec.test_loopback {
        return Err(listen_err("Same Wi-Fi needs Forge's own certificate"));
    }
    Ok(())
}

impl Listener {
    pub async fn start(
        spec: ListenSpec,
        backend: Arc<dyn Backend>,
        pairing: Arc<Mutex<Pairing>>,
    ) -> Result<Listener, RemoteError> {
        Self::start_tuned(spec, backend, pairing, Tuning::default()).await
    }

    pub async fn start_tuned(
        spec: ListenSpec,
        backend: Arc<dyn Backend>,
        pairing: Arc<Mutex<Pairing>>,
        tuning: Tuning,
    ) -> Result<Listener, RemoteError> {
        check_spec(&spec)?;
        let most = Tuning::default();
        let tuning = Tuning {
            header_timeout: tuning.header_timeout.min(most.header_timeout),
            handshake_timeout: tuning.handshake_timeout.min(most.handshake_timeout),
            idle_timeout: tuning.idle_timeout.min(most.idle_timeout),
            heartbeat: tuning.heartbeat.min(most.heartbeat),
            conns_max: tuning.conns_max.min(most.conns_max),
            conns_per_peer: tuning.conns_per_peer.min(most.conns_per_peer),
        };
        let acceptor = match &spec.tls {
            Some(identity) => Some(tls::acceptor(identity)?),
            None => None,
        };
        let socket = TcpListener::bind(spec.addr).await.map_err(|err| {
            listen_err(format!(
                "port {} could not be opened: {err}",
                spec.addr.port()
            ))
        })?;
        let addr = socket
            .local_addr()
            .map_err(|err| listen_err(err.to_string()))?;
        let tls = acceptor.is_some();
        let origins = Origins::new(tls, addr.port(), addr.ip(), &spec.hosts);
        let (shutdown, shutdown_rx) = watch::channel(false);
        let (kicks, _) = broadcast::channel(64);
        let state = Arc::new(State {
            mode: spec.mode,
            bound: spec.bound,
            test_loopback: spec.test_loopback,
            tls,
            origins,
            tuning,
            backend,
            pairing,
            abilities: RwLock::new(spec.abilities),
            limits: Mutex::new(Limits::default()),
            csrf: Mutex::new(HashMap::new()),
            seen: Mutex::new(HashMap::new()),
            streams: Mutex::new(HashMap::new()),
            conns: Mutex::new(HashMap::new()),
            kicks,
            shutdown: shutdown_rx,
        });
        let base_url = state.origins.base_url();
        let task = tokio::spawn(accept_loop(state.clone(), socket, acceptor));
        tracing::info!(target: LOG, mode = spec.mode.as_str(), tls, "remote listener started");
        Ok(Listener {
            addr,
            base_url,
            state,
            shutdown,
            task,
        })
    }

    pub fn addr(&self) -> SocketAddr {
        self.addr
    }

    pub fn base_url(&self) -> String {
        self.base_url.clone()
    }

    pub fn kick(&self, device: DeviceId) {
        lock(&self.state.csrf).remove(&device);
        lock(&self.state.seen).remove(&device);
        let _ = self.state.kicks.send(device);
        tracing::info!(target: LOG, device = device.0, "device streams closed");
    }

    pub fn set_abilities(&self, abilities: AbilitySet) {
        *self
            .state
            .abilities
            .write()
            .unwrap_or_else(PoisonError::into_inner) = abilities;
    }

    pub fn open_streams(&self, device: DeviceId) -> usize {
        lock(&self.state.streams).get(&device).copied().unwrap_or(0)
    }

    pub async fn stop(self) {
        let _ = self.shutdown.send(true);
        let _ = self.task.await;
        tracing::info!(target: LOG, "remote listener stopped");
    }
}

async fn accept_loop(state: Arc<State>, socket: TcpListener, acceptor: Option<TlsAcceptor>) {
    let mut shutdown = state.shutdown.clone();
    loop {
        let accepted = tokio::select! {
            _ = shutdown.changed() => break,
            accepted = socket.accept() => accepted,
        };
        let (stream, peer) = match accepted {
            Ok(pair) => pair,
            Err(err) => {
                tracing::debug!(target: LOG, error = %err, "accept failed");
                tokio::time::sleep(Duration::from_millis(50)).await;
                continue;
            }
        };
        let peer = net::canonical(peer.ip());
        if !state.peer_ok(peer) {
            tracing::info!(target: LOG, peer = %peer, "dropped a peer outside the allowed network");
            continue;
        }
        let Some(slot) = Slot::take(
            &state,
            peer,
            |state| &state.conns,
            state.tuning.conns_max,
            state.tuning.conns_per_peer,
        ) else {
            tracing::info!(target: LOG, peer = %peer, "dropped a connection over the cap");
            continue;
        };
        tokio::spawn(serve(state.clone(), acceptor.clone(), stream, peer, slot));
    }
}

async fn serve(
    state: Arc<State>,
    acceptor: Option<TlsAcceptor>,
    stream: TcpStream,
    peer: IpAddr,
    slot: Slot<IpAddr>,
) {
    let _ = stream.set_nodelay(true);
    match acceptor {
        Some(acceptor) => {
            let handshake =
                tokio::time::timeout(state.tuning.handshake_timeout, acceptor.accept(stream)).await;
            match handshake {
                Ok(Ok(secured)) => run(state, secured, peer).await,
                _ => tracing::debug!(target: LOG, peer = %peer, "TLS handshake refused"),
            }
        }
        None => run(state, stream, peer).await,
    }
    drop(slot);
}

#[derive(Clone)]
struct Clock {
    epoch: Instant,
    last_ms: Arc<AtomicU64>,
}

impl Clock {
    fn new() -> Self {
        Clock {
            epoch: Instant::now(),
            last_ms: Arc::new(AtomicU64::new(0)),
        }
    }

    fn elapsed_ms(&self) -> u64 {
        u64::try_from(self.epoch.elapsed().as_millis()).unwrap_or(u64::MAX)
    }

    fn touch(&self) {
        self.last_ms.store(self.elapsed_ms(), Ordering::Relaxed);
    }

    fn idle(&self) -> Duration {
        let last = self.last_ms.load(Ordering::Relaxed);
        Duration::from_millis(self.elapsed_ms().saturating_sub(last))
    }
}

struct Idle<I> {
    inner: I,
    clock: Clock,
}

impl<I: AsyncRead + Unpin> AsyncRead for Idle<I> {
    fn poll_read(
        self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &mut ReadBuf<'_>,
    ) -> Poll<std::io::Result<()>> {
        let this = self.get_mut();
        let before = buf.filled().len();
        let polled = Pin::new(&mut this.inner).poll_read(cx, buf);
        if matches!(polled, Poll::Ready(Ok(()))) && buf.filled().len() > before {
            this.clock.touch();
        }
        polled
    }
}

impl<I: AsyncWrite + Unpin> AsyncWrite for Idle<I> {
    fn poll_write(
        self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &[u8],
    ) -> Poll<std::io::Result<usize>> {
        let this = self.get_mut();
        let polled = Pin::new(&mut this.inner).poll_write(cx, buf);
        if matches!(polled, Poll::Ready(Ok(written)) if written > 0) {
            this.clock.touch();
        }
        polled
    }

    fn poll_flush(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<std::io::Result<()>> {
        Pin::new(&mut self.get_mut().inner).poll_flush(cx)
    }

    fn poll_shutdown(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<std::io::Result<()>> {
        Pin::new(&mut self.get_mut().inner).poll_shutdown(cx)
    }
}

async fn run<I>(state: Arc<State>, io: I, peer: IpAddr)
where
    I: AsyncRead + AsyncWrite + Unpin + Send + 'static,
{
    let clock = Clock::new();
    let io = Idle {
        inner: io,
        clock: clock.clone(),
    };
    let service_state = state.clone();
    let service_clock = clock.clone();
    let service = hyper::service::service_fn(move |req| {
        let state = service_state.clone();
        let clock = service_clock.clone();
        async move { Ok::<_, Infallible>(handle(state, req, peer, clock).await) }
    });
    let mut builder = hyper::server::conn::http1::Builder::new();
    builder
        .timer(TokioTimer::new())
        .header_read_timeout(state.tuning.header_timeout)
        .max_buf_size(HEAD_MAX)
        .max_headers(HEADERS_MAX)
        .keep_alive(true);
    let conn = builder.serve_connection(TokioIo::new(io), service);
    tokio::pin!(conn);
    let mut shutdown = state.shutdown.clone();
    let tick = (state.tuning.idle_timeout / 4).max(Duration::from_millis(20));
    loop {
        tokio::select! {
            _ = conn.as_mut() => break,
            _ = shutdown.changed() => break,
            () = tokio::time::sleep(tick) => {
                if clock.idle() >= state.tuning.idle_timeout {
                    break;
                }
            }
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Route {
    Page,
    Asset,
    Pair,
    Me,
    Read,
    Do,
    Approval,
    Events,
    Forget,
}

enum Found {
    Route(Route),
    WrongMethod(Method),
    Missing,
}

fn find_route(method: &Method, path: &str) -> Found {
    let (route, allowed) = match path {
        "/" | "/pair" => (Route::Page, Method::GET),
        "/api/pair" => (Route::Pair, Method::POST),
        "/api/me" => (Route::Me, Method::GET),
        "/api/read" => (Route::Read, Method::POST),
        "/api/do" => (Route::Do, Method::POST),
        "/api/approval" => (Route::Approval, Method::POST),
        "/api/events" => (Route::Events, Method::GET),
        "/api/forget" => (Route::Forget, Method::POST),
        _ if path.starts_with("/assets/") && assets::asset(path).is_some() => {
            (Route::Asset, Method::GET)
        }
        _ => return Found::Missing,
    };
    if *method == allowed {
        Found::Route(route)
    } else {
        Found::WrongMethod(allowed)
    }
}

fn route_key(found: &Found) -> &'static str {
    match found {
        Found::Route(Route::Page) => "GET page",
        Found::Route(Route::Asset) => "GET asset",
        Found::Route(Route::Pair) => "POST /api/pair",
        Found::Route(Route::Me) => "GET /api/me",
        Found::Route(Route::Read) => "POST /api/read",
        Found::Route(Route::Do) => "POST /api/do",
        Found::Route(Route::Approval) => "POST /api/approval",
        Found::Route(Route::Events) => "GET /api/events",
        Found::Route(Route::Forget) => "POST /api/forget",
        Found::WrongMethod(_) => "wrong method",
        Found::Missing => "unknown",
    }
}

struct Head {
    path: String,
    authority: Option<String>,
    host: Option<String>,
    origin: Option<String>,
    fetch_site: Option<String>,
    content_type: Option<String>,
    content_length: Option<u64>,
    cookies: Zeroizing<String>,
    csrf: Option<Zeroizing<String>>,
    last_event_id: Option<String>,
    user_agent: Option<String>,
    if_none_match: Option<String>,
}

fn single(headers: &HeaderMap, name: &str) -> Option<String> {
    let mut all = headers.get_all(name).iter();
    let first = all.next()?;
    if all.next().is_some() {
        return None;
    }
    first.to_str().ok().map(str::to_owned)
}

impl Head {
    fn read(req: &Request<Incoming>) -> Head {
        let headers = req.headers();
        let cookies: Vec<&str> = headers
            .get_all(header::COOKIE)
            .iter()
            .filter_map(|value| value.to_str().ok())
            .collect();
        Head {
            path: req.uri().path().to_owned(),
            authority: req.uri().authority().map(|authority| authority.to_string()),
            host: single(headers, "host"),
            origin: single(headers, "origin"),
            fetch_site: single(headers, "sec-fetch-site"),
            content_type: single(headers, "content-type"),
            content_length: single(headers, "content-length").and_then(|text| text.parse().ok()),
            cookies: Zeroizing::new(cookies.join("; ")),
            csrf: single(headers, CSRF_HEADER).map(Zeroizing::new),
            last_event_id: single(headers, "last-event-id"),
            user_agent: single(headers, "user-agent"),
            if_none_match: single(headers, "if-none-match"),
        }
    }
}

async fn handle(
    state: Arc<State>,
    req: Request<Incoming>,
    peer: IpAddr,
    clock: Clock,
) -> Response<Body> {
    let head = Head::read(&req);
    let found = find_route(req.method(), &head.path);
    let route = route_key(&found);
    let api = head.path.starts_with("/api/");
    let (mut response, device) = dispatch(&state, req, head, found, peer, &clock).await;
    for (name, value) in guard::SECURITY_HEADERS {
        set_header(&mut response, name, value);
    }
    if api {
        set_header(&mut response, "cache-control", "no-store");
    }
    tracing::info!(
        target: LOG,
        route,
        status = response.status().as_u16(),
        device = device.map(|device| device.0),
        peer = %peer,
        "request"
    );
    response
}

fn host_ok(state: &State, head: &Head) -> bool {
    let Some(host) = head.host.as_deref() else {
        return false;
    };
    if let Some(authority) = head.authority.as_deref()
        && authority != host
    {
        return false;
    }
    state.origins.host_ok(host)
}

async fn dispatch(
    state: &Arc<State>,
    req: Request<Incoming>,
    head: Head,
    found: Found,
    peer: IpAddr,
    clock: &Clock,
) -> (Response<Body>, Option<DeviceId>) {
    if !host_ok(state, &head) {
        return (reply(StatusCode::MISDIRECTED_REQUEST, Bytes::new()), None);
    }
    let route = match found {
        Found::Route(route) => route,
        Found::WrongMethod(allowed) => {
            let mut response = error_reply(
                StatusCode::METHOD_NOT_ALLOWED,
                "bad_input",
                "this route does not take that method",
                None,
            );
            set_header(&mut response, "allow", allowed.as_str());
            return (response, None);
        }
        Found::Missing => return (not_found(), None),
    };
    let body = req.into_body();
    match route {
        Route::Page => (serve_asset(&head, "/"), None),
        Route::Asset => (serve_asset(&head, &head.path), None),
        Route::Pair => (pair(state, head, body, peer, clock).await, None),
        _ => api(state, head, body, route, peer).await,
    }
}

fn reply(status: StatusCode, bytes: Bytes) -> Response<Body> {
    let mut response = Response::new(Full::new(bytes).boxed_unsync());
    *response.status_mut() = status;
    response
}

fn set_header(response: &mut Response<Body>, name: &str, value: &str) {
    if let (Ok(name), Ok(value)) = (
        HeaderName::from_bytes(name.as_bytes()),
        HeaderValue::from_str(value),
    ) {
        response.headers_mut().insert(name, value);
    }
}

fn json_reply<T: Serialize>(status: StatusCode, value: &T) -> Response<Body> {
    match serde_json::to_vec(value) {
        Ok(bytes) => {
            let mut response = reply(status, Bytes::from(bytes));
            set_header(&mut response, "content-type", "application/json");
            response
        }
        Err(_) => error_reply(
            StatusCode::INTERNAL_SERVER_ERROR,
            "internal",
            "the reply could not be written",
            None,
        ),
    }
}

fn error_reply(
    status: StatusCode,
    code: &str,
    message: &str,
    next: Option<&str>,
) -> Response<Body> {
    let body = json!({"error": {"code": code, "message": message, "next": next}});
    let bytes = serde_json::to_vec(&body).unwrap_or_default();
    let mut response = reply(status, Bytes::from(bytes));
    set_header(&mut response, "content-type", "application/json");
    response
}

fn not_found() -> Response<Body> {
    error_reply(StatusCode::NOT_FOUND, "not_found", "nothing is here", None)
}

fn refused() -> Response<Body> {
    error_reply(
        StatusCode::FORBIDDEN,
        "not_allowed",
        "this request was refused",
        None,
    )
}

fn too_many(retry_after: Duration) -> Response<Body> {
    let mut response = error_reply(
        StatusCode::TOO_MANY_REQUESTS,
        "busy",
        "too many requests; wait a little and try again",
        None,
    );
    let seconds = retry_after.as_secs().max(1).to_string();
    set_header(&mut response, "retry-after", &seconds);
    response
}

fn unavailable() -> Response<Body> {
    error_reply(
        StatusCode::SERVICE_UNAVAILABLE,
        "unavailable",
        "Forge could not do this right now; try again",
        None,
    )
}

fn unpaired(state: &State, clear: bool) -> Response<Body> {
    let mut response = error_reply(
        StatusCode::UNAUTHORIZED,
        "not_paired",
        "this phone is not paired with Forge; pair it again from the computer",
        Some(PAIR_NEXT),
    );
    if clear {
        set_header(&mut response, "set-cookie", &guard::clear_cookie(state.tls));
    }
    response
}

pub fn status_for(code: SurfaceErrorCode) -> u16 {
    match code {
        SurfaceErrorCode::NotAllowed
        | SurfaceErrorCode::NeedsGrant
        | SurfaceErrorCode::NeedsApproval => 403,
        SurfaceErrorCode::NotFound
        | SurfaceErrorCode::UnknownAction
        | SurfaceErrorCode::UnknownResource
        | SurfaceErrorCode::UnknownTopic => 404,
        SurfaceErrorCode::BadInput => 400,
        SurfaceErrorCode::Busy | SurfaceErrorCode::Stale => 409,
        SurfaceErrorCode::Unavailable | SurfaceErrorCode::NoWindow => 503,
        SurfaceErrorCode::Internal => 500,
    }
}

fn surface_reply(err: &SurfaceError) -> Response<Body> {
    let status =
        StatusCode::from_u16(status_for(err.code)).unwrap_or(StatusCode::INTERNAL_SERVER_ERROR);
    error_reply(status, err.code.as_str(), &err.message, err.next.as_deref())
}

fn serve_asset(head: &Head, path: &str) -> Response<Body> {
    let Some((bytes, kind)) = assets::asset(path) else {
        return not_found();
    };
    let tag = assets::etag(bytes);
    let mut response = if head.if_none_match.as_deref() == Some(tag.as_str()) {
        reply(StatusCode::NOT_MODIFIED, Bytes::new())
    } else {
        let mut response = reply(StatusCode::OK, Bytes::from_static(bytes));
        set_header(&mut response, "content-type", kind);
        response
    };
    set_header(&mut response, "etag", &tag);
    set_header(&mut response, "cache-control", "no-cache");
    response
}

fn write_guard(state: &State, head: &Head) -> Option<Response<Body>> {
    if !guard::fetch_site_ok(head.fetch_site.as_deref(), true) {
        return Some(refused());
    }
    if !head
        .origin
        .as_deref()
        .is_some_and(|origin| state.origins.origin_ok(origin))
    {
        return Some(refused());
    }
    if !guard::json_content_type(head.content_type.as_deref()) {
        return Some(error_reply(
            StatusCode::UNSUPPORTED_MEDIA_TYPE,
            "bad_input",
            "send JSON with Content-Type: application/json",
            None,
        ));
    }
    if head
        .content_length
        .is_some_and(|length| length > BODY_MAX as u64)
    {
        return Some(too_large());
    }
    None
}

fn too_large() -> Response<Body> {
    error_reply(
        StatusCode::PAYLOAD_TOO_LARGE,
        "bad_input",
        "the request body is too large",
        None,
    )
}

async fn read_json<T: for<'de> Deserialize<'de>>(body: Incoming) -> Result<T, Response<Body>> {
    let read = tokio::time::timeout(BODY_TIMEOUT, Limited::new(body, BODY_MAX).collect());
    let Ok(read) = read.await else {
        return Err(error_reply(
            StatusCode::REQUEST_TIMEOUT,
            "bad_input",
            "the request body took too long; send it again",
            None,
        ));
    };
    let collected = match read {
        Ok(collected) => collected.to_bytes(),
        Err(err) if err.downcast_ref::<LengthLimitError>().is_some() => return Err(too_large()),
        Err(_) => {
            return Err(error_reply(
                StatusCode::BAD_REQUEST,
                "bad_input",
                "the request body could not be read",
                None,
            ));
        }
    };
    serde_json::from_slice(&collected).map_err(|_| {
        error_reply(
            StatusCode::BAD_REQUEST,
            "bad_input",
            "the request body is not the JSON this route takes",
            None,
        )
    })
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct PairBody {
    code: String,
    #[serde(default)]
    name: Option<String>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ReadBody {
    id: String,
    #[serde(default)]
    params: Value,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct DoBody {
    id: String,
    #[serde(default)]
    input: Value,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct DecideBody {
    id: ApprovalId,
    allow: bool,
}

pub fn browser_family(user_agent: Option<&str>) -> &'static str {
    let agent = user_agent.unwrap_or("");
    if agent.contains("Edg") {
        "Edge"
    } else if agent.contains("Firefox") || agent.contains("FxiOS") {
        "Firefox"
    } else if agent.contains("SamsungBrowser") {
        "Samsung Internet"
    } else if agent.contains("CriOS") || agent.contains("Chrome") {
        "Chrome"
    } else if agent.contains("Safari") {
        "Safari"
    } else {
        "Browser"
    }
}

pub fn device_name(given: Option<&str>, agent: &str) -> String {
    let cleaned: String = given
        .unwrap_or("")
        .chars()
        .filter(|ch| !ch.is_control())
        .collect::<String>()
        .trim()
        .chars()
        .take(forge_core::ipc_remote::DEVICE_NAME_MAX)
        .collect();
    if cleaned.is_empty() {
        format!("Phone · {agent}")
    } else {
        cleaned
    }
}

async fn kept_alive<T>(clock: &Clock, work: impl Future<Output = T>) -> T {
    tokio::pin!(work);
    let mut beat = tokio::time::interval(Duration::from_secs(5));
    loop {
        tokio::select! {
            out = &mut work => return out,
            _ = beat.tick() => clock.touch(),
        }
    }
}

async fn pair(
    state: &Arc<State>,
    head: Head,
    body: Incoming,
    peer: IpAddr,
    clock: &Clock,
) -> Response<Body> {
    if let Some(refusal) = write_guard(state, &head) {
        return refusal;
    }
    let now = Instant::now();
    {
        let mut limits = lock(&state.limits);
        let peer_ok = limits.allow(LimitKey::PairPeer(peer), now);
        if !peer_ok {
            return too_many(limits.retry_after(LimitKey::PairPeer(peer), now));
        }
        if !limits.allow(LimitKey::PairTotal, now) {
            return too_many(limits.retry_after(LimitKey::PairTotal, now));
        }
    }
    let asked: PairBody = match read_json(body).await {
        Ok(asked) => asked,
        Err(response) => return response,
    };
    let redeemed = lock(&state.pairing).redeem(peer, &asked.code, Instant::now());
    match redeemed {
        Ok(()) => {}
        Err(PairRefusal::PeerLocked { until } | PairRefusal::Locked { until }) => {
            return too_many(until.saturating_duration_since(Instant::now()));
        }
        Err(PairRefusal::TooMany { retry_after }) => return too_many(retry_after),
        Err(PairRefusal::NoCode | PairRefusal::Expired | PairRefusal::Wrong) => {
            return error_reply(
                StatusCode::FORBIDDEN,
                "not_allowed",
                "this pairing code does not work; show a new code on the computer",
                Some(PAIR_NEXT),
            );
        }
    }
    let Ok((secret, sha)) = token::mint() else {
        return unavailable();
    };
    let secret = Zeroizing::new(secret);
    let agent = browser_family(head.user_agent.as_deref());
    let name = device_name(asked.name.as_deref(), agent);
    match kept_alive(clock, state.backend.pair(name, agent.to_owned(), sha)).await {
        Ok(record) => {
            let device_token = token::cookie_value(record.id, &secret);
            let left_ms = record
                .expires_ms
                .saturating_sub(forge_core::now_ms())
                .max(0);
            let max_age = Duration::from_millis(u64::try_from(left_ms).unwrap_or(0));
            let mut response = json_reply(
                StatusCode::OK,
                &json!({"device": {
                    "id": record.id,
                    "name": record.name,
                    "expires_ms": record.expires_ms,
                }}),
            );
            set_header(
                &mut response,
                "set-cookie",
                &guard::set_cookie(&device_token, max_age, state.tls),
            );
            tracing::info!(target: LOG, device = record.id.0, peer = %peer, "phone paired");
            response
        }
        Err(err) => surface_reply(&err),
    }
}

async fn authenticate(
    state: &Arc<State>,
    head: &Head,
    peer: IpAddr,
) -> Result<DeviceRecord, Response<Body>> {
    let now = Instant::now();
    {
        let limits = lock(&state.limits);
        if limits.blocked(LimitKey::BadAuth(peer), now) {
            return Err(too_many(limits.retry_after(LimitKey::BadAuth(peer), now)));
        }
    }
    let Some(value) = guard::cookie_for(std::iter::once(head.cookies.as_str()), state.tls) else {
        return Err(unpaired(state, false));
    };
    let value = Zeroizing::new(value.to_owned());
    let verdict = match token::parse(&value) {
        None => None,
        Some((device, secret)) => match state.backend.device(device).await {
            Some(record) => {
                let matched = token::matches(secret, &record.token_sha);
                (matched && record.id == device && record.live(forge_core::now_ms()))
                    .then_some(record)
            }
            None => {
                let _ = token::dummy_match(secret);
                None
            }
        },
    };
    match verdict {
        Some(record) => {
            state.mark_seen(record.id);
            Ok(record)
        }
        None => {
            let now = Instant::now();
            let mut limits = lock(&state.limits);
            if limits.allow(LimitKey::BadAuth(peer), now) {
                Err(unpaired(state, true))
            } else {
                Err(too_many(limits.retry_after(LimitKey::BadAuth(peer), now)))
            }
        }
    }
}

pub fn phone_may(id: &str, abilities: &AbilitySet) -> bool {
    policy_refusal(id, abilities).is_none()
}

pub fn phone_may_do(id: &str, input: &Value, abilities: &AbilitySet) -> bool {
    phone_may(id, abilities) && remote_policy::input_needs(id, input, abilities).is_none()
}

fn policy_refusal(id: &str, abilities: &AbilitySet) -> Option<Response<Body>> {
    if id.is_empty() || id.len() > ID_CHARS_MAX {
        return Some(error_reply(
            StatusCode::BAD_REQUEST,
            "bad_input",
            "name a catalogue id",
            None,
        ));
    }
    match remote_policy::ability_for(id) {
        None => Some(error_reply(
            StatusCode::FORBIDDEN,
            "not_allowed",
            &format!("\"{id}\" is never reachable from a phone"),
            None,
        )),
        Some(ability) if !abilities.contains(ability) => Some(error_reply(
            StatusCode::FORBIDDEN,
            "not_allowed",
            &format!("\"{id}\" is turned off for phones"),
            Some("Settings › Remote access › What a paired phone can do"),
        )),
        Some(_) => None,
    }
}

async fn api(
    state: &Arc<State>,
    head: Head,
    body: Incoming,
    route: Route,
    peer: IpAddr,
) -> (Response<Body>, Option<DeviceId>) {
    let write = matches!(
        route,
        Route::Read | Route::Do | Route::Approval | Route::Forget
    );
    if write {
        if let Some(refusal) = write_guard(state, &head) {
            return (refusal, None);
        }
    } else if !guard::fetch_site_ok(head.fetch_site.as_deref(), false) {
        return (refused(), None);
    }
    let record = match authenticate(state, &head, peer).await {
        Ok(record) => record,
        Err(response) => return (response, None),
    };
    let device = record.id;
    if write {
        let known = lock(&state.csrf).get(&device).cloned();
        let matched = match (head.csrf.as_deref(), known.as_deref()) {
            (Some(given), Some(known)) => token::same_secret(given, known),
            _ => false,
        };
        if !matched {
            return (refused(), Some(device));
        }
    }
    let key = match route {
        Route::Do | Route::Forget => LimitKey::Act(device),
        Route::Approval => LimitKey::Decide(device),
        _ => LimitKey::Read(device),
    };
    {
        let now = Instant::now();
        let mut limits = lock(&state.limits);
        if !limits.allow(key, now) {
            return (too_many(limits.retry_after(key, now)), Some(device));
        }
    }
    let who = DeviceCtx {
        device,
        abilities: state.abilities(),
    };
    let response = match route {
        Route::Me => me(state, &record, &who),
        Route::Read => read(state, body, who).await,
        Route::Do => act(state, body, who).await,
        Route::Approval => decide(state, body, who).await,
        Route::Events => events(state, &head, who, &record).await,
        Route::Forget => forget(state, who.device).await,
        Route::Page | Route::Asset | Route::Pair => not_found(),
    };
    (response, Some(device))
}

fn me(state: &State, record: &DeviceRecord, who: &DeviceCtx) -> Response<Body> {
    let Ok(csrf) = state.csrf_for(record.id) else {
        return unavailable();
    };
    json_reply(
        StatusCode::OK,
        &json!({
            "device": {"id": record.id, "name": record.name, "expires_ms": record.expires_ms},
            "abilities": who.abilities,
            "files": "none",
            "via": state.mode.as_str(),
            "computer": state.origins.computer(),
            "csrf": csrf.as_str(),
        }),
    )
}

async fn read(state: &State, body: Incoming, who: DeviceCtx) -> Response<Body> {
    let asked: ReadBody = match read_json(body).await {
        Ok(asked) => asked,
        Err(response) => return response,
    };
    if let Some(refusal) = policy_refusal(&asked.id, &who.abilities) {
        return refusal;
    }
    let params = if asked.params.is_null() {
        json!({})
    } else {
        asked.params
    };
    match state.backend.read(who, asked.id, params).await {
        Ok(outcome) => json_reply(StatusCode::OK, &outcome),
        Err(err) => surface_reply(&err),
    }
}

async fn act(state: &State, body: Incoming, who: DeviceCtx) -> Response<Body> {
    let asked: DoBody = match read_json(body).await {
        Ok(asked) => asked,
        Err(response) => return response,
    };
    if let Some(refusal) = policy_refusal(&asked.id, &who.abilities) {
        return refusal;
    }
    let input = if asked.input.is_null() {
        json!({})
    } else {
        asked.input
    };
    if !phone_may_do(&asked.id, &input, &who.abilities) {
        return error_reply(
            StatusCode::FORBIDDEN,
            "not_allowed",
            "deciding approvals from a phone is off; decide on the desktop",
            Some("Settings › Remote access › What a paired phone can do"),
        );
    }
    match state.backend.act(who, asked.id, input).await {
        Ok(outcome) => json_reply(StatusCode::OK, &outcome),
        Err(err) => surface_reply(&err),
    }
}

async fn forget(state: &State, device: DeviceId) -> Response<Body> {
    if let Err(err) = state.backend.forget(device).await {
        return surface_reply(&err);
    }
    lock(&state.csrf).remove(&device);
    lock(&state.seen).remove(&device);
    let _ = state.kicks.send(device);
    tracing::info!(target: LOG, device = device.0, "phone forgot itself");
    let mut response = json_reply(
        StatusCode::OK,
        &json!({"text": "this phone is forgotten; pair it again from the computer to use it"}),
    );
    set_header(&mut response, "set-cookie", &guard::clear_cookie(state.tls));
    response
}

async fn decide(state: &State, body: Incoming, who: DeviceCtx) -> Response<Body> {
    let asked: DecideBody = match read_json(body).await {
        Ok(asked) => asked,
        Err(response) => return response,
    };
    if !who.abilities.contains(Ability::Approve) {
        return error_reply(
            StatusCode::FORBIDDEN,
            "not_allowed",
            "deciding approvals from a phone is off; decide on the desktop",
            Some("Settings › Remote access › What a paired phone can do"),
        );
    }
    match state.backend.decide(who, asked.id, asked.allow).await {
        Ok(text) => json_reply(StatusCode::OK, &json!({"text": text})),
        Err(err) => surface_reply(&err),
    }
}

struct Sse {
    state: Arc<State>,
    device: DeviceId,
    events: BoxStream<'static, EventLine>,
    kicks: broadcast::Receiver<DeviceId>,
    shutdown: watch::Receiver<bool>,
    heartbeat: tokio::time::Interval,
    deadline: tokio::time::Instant,
    opened: bool,
    _slot: Slot<DeviceId>,
}

impl Sse {
    async fn next(&mut self) -> Option<Bytes> {
        if !self.opened {
            self.opened = true;
            return Some(Bytes::from_static(b"retry: 3000\n\n"));
        }
        loop {
            tokio::select! {
                _ = self.shutdown.changed() => return None,
                kicked = self.kicks.recv() => match kicked {
                    Ok(device) if device == self.device => return None,
                    Ok(_) => {}
                    Err(broadcast::error::RecvError::Lagged(_)) => {
                        if !self.state.still_live(self.device).await {
                            return None;
                        }
                    }
                    Err(broadcast::error::RecvError::Closed) => return None,
                },
                () = tokio::time::sleep_until(self.deadline) => return None,
                _ = self.heartbeat.tick() => {
                    if !self.state.still_live(self.device).await {
                        return None;
                    }
                    return Some(Bytes::from_static(b": hb\n\n"));
                }
                event = self.events.next() => match event {
                    None => return None,
                    Some(event) => {
                        if let Some(frame) = self.state.frame(&event) {
                            return Some(frame);
                        }
                    }
                },
            }
        }
    }
}

async fn events(
    state: &Arc<State>,
    head: &Head,
    who: DeviceCtx,
    record: &DeviceRecord,
) -> Response<Body> {
    let device = who.device;
    let Some(slot) = Slot::take(
        state,
        device,
        |state| &state.streams,
        usize::MAX,
        STREAMS_PER_DEVICE,
    ) else {
        return too_many(Duration::from_secs(5));
    };
    let after = head
        .last_event_id
        .as_deref()
        .and_then(|text| text.trim().parse::<u64>().ok());
    let kicks = state.kicks.subscribe();
    let stream = match state.backend.events(who, after).await {
        Ok(stream) => stream,
        Err(err) => return surface_reply(&err),
    };
    let left_ms = record
        .expires_ms
        .saturating_sub(forge_core::now_ms())
        .max(0);
    let left = Duration::from_millis(u64::try_from(left_ms).unwrap_or(0));
    let beat = state.tuning.heartbeat;
    let start = tokio::time::Instant::now();
    let sse = Sse {
        state: state.clone(),
        device,
        events: stream,
        kicks,
        shutdown: state.shutdown.clone(),
        heartbeat: tokio::time::interval_at(start + beat, beat),
        deadline: start + left,
        opened: false,
        _slot: slot,
    };
    let frames = futures_util::stream::unfold(sse, |mut sse| async move {
        let bytes = sse.next().await?;
        Some((Ok::<_, Infallible>(Frame::data(bytes)), sse))
    });
    let mut response = Response::new(StreamBody::new(frames).boxed_unsync());
    set_header(
        &mut response,
        "content-type",
        "text/event-stream; charset=utf-8",
    );
    set_header(&mut response, "x-accel-buffering", "no");
    response
}
