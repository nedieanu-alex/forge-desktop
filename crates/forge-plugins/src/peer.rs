use std::collections::{HashMap, VecDeque};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

use forge_plugin_api::codes;
use serde_json::{Value, json};
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt};
use tokio::sync::{Semaphore, mpsc, oneshot, watch};
use tokio::time::Instant;

use crate::PluginError;

pub const MAX_LINE_BYTES: usize = 8 * 1024 * 1024;
pub const OUTBOX: usize = 256;
pub const MAX_PARSE_ERRORS_PER_MINUTE: usize = 100;
pub const HOST_CALLS_IN_FLIGHT: usize = 8;
pub const HOST_CALLS_PER_SECOND: usize = 200;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RpcError {
    pub code: i64,
    pub message: String,
}

impl RpcError {
    pub fn new(code: i64, message: impl Into<String>) -> Self {
        RpcError {
            code,
            message: message.into(),
        }
    }
}

pub trait PeerHandler: Send + Sync {
    fn request(&self, method: &str, params: Value) -> Result<Value, RpcError>;
    fn notify(&self, method: &str, params: Value);
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PeerLimits {
    pub max_line_bytes: usize,
    pub outbox: usize,
    pub parse_errors_per_minute: usize,
    pub host_in_flight: usize,
    pub host_per_second: usize,
}

impl Default for PeerLimits {
    fn default() -> Self {
        PeerLimits {
            max_line_bytes: MAX_LINE_BYTES,
            outbox: OUTBOX,
            parse_errors_per_minute: MAX_PARSE_ERRORS_PER_MINUTE,
            host_in_flight: HOST_CALLS_IN_FLIGHT,
            host_per_second: HOST_CALLS_PER_SECOND,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Ended {
    Closed,
    Stopped,
    LineTooLong,
    ParseErrors,
    OutboxFull,
    HandlerPanicked,
    Io(String),
}

impl Ended {
    pub fn is_crash(&self) -> bool {
        !matches!(self, Ended::Stopped)
    }
}

impl std::fmt::Display for Ended {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Ended::Closed => f.write_str("its output closed"),
            Ended::Stopped => f.write_str("Forge stopped it"),
            Ended::LineTooLong => f.write_str("it sent a line over the size cap"),
            Ended::ParseErrors => f.write_str("it sent too many lines Forge could not read"),
            Ended::OutboxFull => f.write_str("it stopped reading what Forge sent"),
            Ended::HandlerPanicked => f.write_str("Forge's supervisor for it failed"),
            Ended::Io(err) => write!(f, "its pipe failed: {err}"),
        }
    }
}

type Reply = Result<Value, RpcError>;

struct Inner {
    outbox: mpsc::Sender<String>,
    pending: Mutex<HashMap<u64, oneshot::Sender<Reply>>>,
    next_id: AtomicU64,
    ended: watch::Sender<Option<Ended>>,
}

impl Inner {
    fn end(&self, why: Ended) {
        let changed = self.ended.send_if_modified(|slot| {
            if slot.is_none() {
                *slot = Some(why);
                true
            } else {
                false
            }
        });
        if changed {
            self.pending
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .clear();
        }
    }

    fn send_line(&self, line: String) -> bool {
        match self.outbox.try_send(line) {
            Ok(()) => true,
            Err(mpsc::error::TrySendError::Full(_)) => {
                self.end(Ended::OutboxFull);
                false
            }
            Err(mpsc::error::TrySendError::Closed(_)) => false,
        }
    }
}

#[derive(Clone)]
pub struct Peer {
    inner: Arc<Inner>,
}

impl std::fmt::Debug for Peer {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Peer")
            .field("ended", &self.ended())
            .finish_non_exhaustive()
    }
}

impl Peer {
    pub fn start(
        reader: Box<dyn AsyncRead + Send + Unpin>,
        writer: Box<dyn AsyncWrite + Send + Unpin>,
        handler: Arc<dyn PeerHandler>,
        limits: PeerLimits,
    ) -> Peer {
        let (outbox, rx) = mpsc::channel(limits.outbox.max(1));
        let (ended, _) = watch::channel(None);
        let inner = Arc::new(Inner {
            outbox,
            pending: Mutex::new(HashMap::new()),
            next_id: AtomicU64::new(1),
            ended,
        });
        tokio::spawn(write_loop(Arc::clone(&inner), writer, rx));
        tokio::spawn(read_loop(Arc::clone(&inner), reader, handler, limits));
        Peer { inner }
    }

    pub fn ended(&self) -> Option<Ended> {
        self.inner.ended.borrow().clone()
    }

    pub async fn wait_ended(&self) -> Ended {
        let mut rx = self.inner.ended.subscribe();
        loop {
            if let Some(why) = rx.borrow_and_update().clone() {
                return why;
            }
            if rx.changed().await.is_err() {
                return Ended::Closed;
            }
        }
    }

    pub async fn request(
        &self,
        method: &str,
        params: Value,
        deadline: Duration,
    ) -> Result<Value, PluginError> {
        if let Some(why) = self.ended() {
            return Err(PluginError::Crashed {
                message: why.to_string(),
            });
        }
        let id = self.inner.next_id.fetch_add(1, Ordering::Relaxed);
        let (tx, rx) = oneshot::channel();
        self.inner
            .pending
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .insert(id, tx);
        let line = json!({"jsonrpc": "2.0", "id": id, "method": method, "params": params});
        self.inner.send_line(line.to_string());
        match tokio::time::timeout(deadline, rx).await {
            Ok(Ok(Ok(value))) => Ok(value),
            Ok(Ok(Err(err))) => Err(PluginError::Rpc {
                code: err.code,
                message: err.message,
            }),
            Ok(Err(_)) => Err(PluginError::Crashed {
                message: self.ended().unwrap_or(Ended::Closed).to_string(),
            }),
            Err(_) => {
                self.inner
                    .pending
                    .lock()
                    .unwrap_or_else(PoisonError::into_inner)
                    .remove(&id);
                Err(PluginError::Timeout {
                    what: method.to_owned(),
                    secs: u32::try_from(deadline.as_secs()).unwrap_or(u32::MAX),
                })
            }
        }
    }

    pub fn notify(&self, method: &str, params: Value) -> Result<(), PluginError> {
        if let Some(why) = self.ended() {
            return Err(PluginError::Crashed {
                message: why.to_string(),
            });
        }
        let line = json!({"jsonrpc": "2.0", "method": method, "params": params});
        if self.inner.send_line(line.to_string()) {
            Ok(())
        } else {
            Err(PluginError::Crashed {
                message: self.ended().unwrap_or(Ended::Closed).to_string(),
            })
        }
    }

    pub fn end(&self, why: Ended) {
        self.inner.end(why);
    }

    pub async fn close(&self) {
        self.inner.end(Ended::Stopped);
    }
}

async fn write_loop(
    inner: Arc<Inner>,
    mut writer: Box<dyn AsyncWrite + Send + Unpin>,
    mut rx: mpsc::Receiver<String>,
) {
    let mut ended = inner.ended.subscribe();
    loop {
        let line = tokio::select! {
            biased;
            line = rx.recv() => line,
            _ = ended.wait_for(Option::is_some) => None,
        };
        let line = match line {
            Some(line) => Some(line),
            None if *inner.ended.borrow() == Some(Ended::Stopped) => rx.try_recv().ok(),
            None => None,
        };
        let Some(mut line) = line else { break };
        line.push('\n');
        let wrote = async {
            writer.write_all(line.as_bytes()).await?;
            writer.flush().await
        }
        .await;
        if let Err(err) = wrote {
            inner.end(Ended::Io(err.to_string()));
            break;
        }
    }
    let _ = writer.shutdown().await;
}

struct Window {
    span: Duration,
    times: VecDeque<Instant>,
}

impl Window {
    fn new(span: Duration) -> Self {
        Window {
            span,
            times: VecDeque::new(),
        }
    }

    fn hit(&mut self) -> usize {
        let now = Instant::now();
        while self
            .times
            .front()
            .is_some_and(|t| now.duration_since(*t) >= self.span)
        {
            self.times.pop_front();
        }
        self.times.push_back(now);
        self.times.len()
    }
}

async fn read_loop(
    inner: Arc<Inner>,
    mut reader: Box<dyn AsyncRead + Send + Unpin>,
    handler: Arc<dyn PeerHandler>,
    limits: PeerLimits,
) {
    let mut ended = inner.ended.subscribe();
    let mut buf: Vec<u8> = Vec::new();
    let mut chunk = vec![0u8; 64 * 1024];
    let mut parse_errors = Window::new(Duration::from_secs(60));
    let mut host_calls = Window::new(Duration::from_secs(1));
    let in_flight = Arc::new(Semaphore::new(limits.host_in_flight));
    loop {
        let read = tokio::select! {
            read = reader.read(&mut chunk) => read,
            _ = ended.wait_for(Option::is_some) => return,
        };
        let n = match read {
            Ok(0) => {
                inner.end(Ended::Closed);
                return;
            }
            Ok(n) => n,
            Err(err) => {
                inner.end(Ended::Io(err.to_string()));
                return;
            }
        };
        let mut scan_from = buf.len();
        buf.extend_from_slice(chunk.get(..n).unwrap_or_default());
        while let Some(pos) = buf
            .get(scan_from..)
            .and_then(|rest| rest.iter().position(|b| *b == b'\n'))
        {
            let end = scan_from + pos;
            if end > limits.max_line_bytes {
                inner.end(Ended::LineTooLong);
                return;
            }
            let line: Vec<u8> = buf.drain(..=end).collect();
            scan_from = 0;
            let text = line.get(..end).unwrap_or_default();
            if text.iter().all(u8::is_ascii_whitespace) {
                continue;
            }
            match serde_json::from_slice::<Value>(text) {
                Ok(msg) => {
                    dispatch(&inner, &handler, &in_flight, &mut host_calls, &limits, msg);
                }
                Err(_) => {
                    if parse_errors.hit() > limits.parse_errors_per_minute {
                        inner.end(Ended::ParseErrors);
                        return;
                    }
                }
            }
            if inner.ended.borrow().is_some() {
                return;
            }
        }
        if buf.len() > limits.max_line_bytes {
            inner.end(Ended::LineTooLong);
            return;
        }
    }
}

fn reply_line(id: &Value, reply: Reply) -> String {
    match reply {
        Ok(result) => json!({"jsonrpc": "2.0", "id": id, "result": result}),
        Err(err) => json!({
            "jsonrpc": "2.0",
            "id": id,
            "error": {"code": err.code, "message": err.message},
        }),
    }
    .to_string()
}

fn dispatch(
    inner: &Arc<Inner>,
    handler: &Arc<dyn PeerHandler>,
    in_flight: &Arc<Semaphore>,
    host_calls: &mut Window,
    limits: &PeerLimits,
    msg: Value,
) {
    let id = msg.get("id").filter(|id| !id.is_null()).cloned();
    let method = msg.get("method").and_then(Value::as_str).map(str::to_owned);
    match (method, id) {
        (Some(method), Some(id)) => {
            let params = msg.get("params").cloned().unwrap_or(Value::Null);
            if host_calls.hit() > limits.host_per_second {
                inner.send_line(reply_line(
                    &id,
                    Err(RpcError::new(codes::RATE_LIMITED, "rate_limited")),
                ));
                return;
            }
            let Ok(permit) = Arc::clone(in_flight).try_acquire_owned() else {
                inner.send_line(reply_line(
                    &id,
                    Err(RpcError::new(codes::RATE_LIMITED, "rate_limited")),
                ));
                return;
            };
            let handler = Arc::clone(handler);
            let inner = Arc::clone(inner);
            tokio::spawn(async move {
                let work = tokio::spawn(async move { handler.request(&method, params) });
                let outcome = work.await;
                drop(permit);
                match outcome {
                    Ok(reply) => {
                        inner.send_line(reply_line(&id, reply));
                    }
                    Err(_) => inner.end(Ended::HandlerPanicked),
                }
            });
        }
        (Some(method), None) => {
            if host_calls.hit() > limits.host_per_second {
                return;
            }
            let params = msg.get("params").cloned().unwrap_or(Value::Null);
            let handler = Arc::clone(handler);
            let inner = Arc::clone(inner);
            tokio::spawn(async move {
                let work = tokio::spawn(async move { handler.notify(&method, params) });
                if work.await.is_err() {
                    inner.end(Ended::HandlerPanicked);
                }
            });
        }
        (None, Some(id)) => {
            let Some(id) = id.as_u64() else { return };
            let reply = match msg.get("error") {
                Some(err) => Err(RpcError::new(
                    err.get("code").and_then(Value::as_i64).unwrap_or(-32603),
                    err.get("message")
                        .and_then(Value::as_str)
                        .unwrap_or_default(),
                )),
                None => Ok(msg.get("result").cloned().unwrap_or(Value::Null)),
            };
            let waiter = inner
                .pending
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .remove(&id);
            if let Some(tx) = waiter {
                let _ = tx.send(reply);
            }
        }
        (None, None) => {}
    }
}
