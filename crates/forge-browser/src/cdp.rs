//! Raw CDP seam and the owned WebSocket transport behind it. Everything above this module is
//! Forge code; browser policy and service code never see WebSocket framing.

use std::collections::HashMap;
use std::pin::Pin;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};

use futures_util::stream::BoxStream;
use futures_util::{SinkExt, StreamExt};
use serde_json::Value;
use serde_json::json;
use tokio::net::TcpStream;
use tokio::sync::{broadcast, oneshot};
use tokio::task::JoinHandle;
use tokio_stream::wrappers::BroadcastStream;
use tokio_tungstenite::MaybeTlsStream;
use tokio_tungstenite::tungstenite::Message;

pub type BoxFuture<'a, T> = Pin<Box<dyn Future<Output = T> + Send + 'a>>;

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct CdpSession(pub String);

#[derive(Debug, Clone, PartialEq)]
pub struct CdpEvent {
    pub session: Option<CdpSession>,
    /// CDP method, for example `Page.screencastFrame`.
    pub method: String,
    pub params: Value,
}

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum CdpError {
    #[error("CDP transport: {0}")]
    Transport(String),
    #[error("CDP error: {0}")]
    Chrome(String),
    #[error("CDP connection closed")]
    Closed,
    /// Endpoint validation refused the connection before any network IO.
    #[error("CDP endpoint refused: {0}")]
    Refused(String),
}

pub trait CdpLink: Send + Sync {
    fn send<'a>(
        &'a self,
        session: Option<CdpSession>,
        method: &'static str,
        params: Value,
    ) -> BoxFuture<'a, Result<Value, CdpError>>;

    fn events(&self) -> BoxStream<'static, CdpEvent>;

    fn is_closed(&self) -> bool {
        false
    }
}

type Pending = Arc<Mutex<HashMap<u64, oneshot::Sender<Result<Value, CdpError>>>>>;
type ChromeWebSocket = tokio_tungstenite::WebSocketStream<MaybeTlsStream<TcpStream>>;

/// Owned thin CDP transport over one loopback WebSocket. Commands share the connection and
/// events are broadcast to subscribers; Chrome target sessions stay explicit in every call.
pub struct WsCdpLink {
    writer: tokio::sync::Mutex<futures_util::stream::SplitSink<ChromeWebSocket, Message>>,
    pending: Pending,
    next_id: AtomicU64,
    events_tx: broadcast::Sender<CdpEvent>,
    reader: Mutex<JoinHandle<()>>,
}

impl WsCdpLink {
    /// Connect one WebSocket CDP endpoint, usually the browser endpoint read from
    /// `DevToolsActivePort`. The URL is supplied by the local browser process.
    pub async fn connect(url: impl AsRef<str>) -> Result<Self, CdpError> {
        let url = url.as_ref();
        validate_loopback_ws(url)?;
        let (socket, _) = tokio_tungstenite::connect_async(url)
            .await
            .map_err(|err| CdpError::Transport(err.to_string()))?;
        let (writer, mut reader) = socket.split();
        let pending: Pending = Arc::new(Mutex::new(HashMap::new()));
        let (events_tx, _) = broadcast::channel(1024);
        let reader_pending = pending.clone();
        let reader_events = events_tx.clone();
        let reader = tokio::spawn(async move {
            while let Some(message) = reader.next().await {
                match message {
                    Ok(Message::Text(text)) => {
                        handle_cdp_text(text.as_str(), &reader_pending, &reader_events);
                    }
                    Ok(Message::Close(_)) => break,
                    Ok(_) => {}
                    Err(_) => break,
                }
            }
            fail_pending(&reader_pending);
        });
        Ok(WsCdpLink {
            writer: tokio::sync::Mutex::new(writer),
            pending,
            next_id: AtomicU64::new(1),
            events_tx,
            reader: Mutex::new(reader),
        })
    }
}

impl Drop for WsCdpLink {
    fn drop(&mut self) {
        if let Ok(reader) = self.reader.lock() {
            reader.abort();
        }
    }
}

impl CdpLink for WsCdpLink {
    fn send<'a>(
        &'a self,
        session: Option<CdpSession>,
        method: &'static str,
        params: Value,
    ) -> BoxFuture<'a, Result<Value, CdpError>> {
        Box::pin(async move {
            let id = self.next_id.fetch_add(1, Ordering::SeqCst);
            let (tx, rx) = oneshot::channel();
            match self.pending.lock() {
                Ok(mut pending) => {
                    pending.insert(id, tx);
                }
                Err(_) => {
                    return Err(CdpError::Transport("CDP pending table poisoned".into()));
                }
            }
            let mut command = json!({
                "id": id,
                "method": method,
                "params": params,
            });
            if let Some(session) = session {
                command["sessionId"] = Value::String(session.0);
            }
            let sent = self
                .writer
                .lock()
                .await
                .send(Message::text(command.to_string()))
                .await;
            if let Err(err) = sent {
                remove_pending(&self.pending, id);
                return Err(CdpError::Transport(err.to_string()));
            }
            rx.await.map_err(|_| CdpError::Closed)?
        })
    }

    fn events(&self) -> BoxStream<'static, CdpEvent> {
        let stream = BroadcastStream::new(self.events_tx.subscribe())
            .filter_map(|event| async move { event.ok() });
        Box::pin(stream)
    }

    fn is_closed(&self) -> bool {
        self.reader
            .lock()
            .map(|reader| reader.is_finished())
            .unwrap_or(true)
    }
}

fn validate_loopback_ws(url: &str) -> Result<(), CdpError> {
    let parsed = url::Url::parse(url)
        .map_err(|err| CdpError::Refused(format!("invalid WebSocket URL: {err}")))?;
    let loopback = parsed
        .host_str()
        .is_some_and(|host| host == "localhost" || host == "127.0.0.1" || host == "::1");
    if parsed.scheme() != "ws" || !loopback {
        return Err(CdpError::Refused(
            "CDP endpoint must be a loopback ws:// URL".into(),
        ));
    }
    Ok(())
}

fn remove_pending(pending: &Pending, id: u64) {
    if let Ok(mut pending) = pending.lock() {
        pending.remove(&id);
    }
}

fn fail_pending(pending: &Pending) {
    if let Ok(mut pending) = pending.lock() {
        for (_, tx) in pending.drain() {
            let _ = tx.send(Err(CdpError::Closed));
        }
    }
}

fn handle_cdp_text(text: &str, pending: &Pending, events: &broadcast::Sender<CdpEvent>) {
    let Ok(value) = serde_json::from_str::<Value>(text) else {
        return;
    };
    if let Some(id) = value.get("id").and_then(Value::as_u64) {
        let outcome = if let Some(error) = value.get("error") {
            let message = error
                .get("message")
                .and_then(Value::as_str)
                .unwrap_or("unknown CDP error");
            Err(CdpError::Chrome(message.into()))
        } else {
            Ok(value.get("result").cloned().unwrap_or(Value::Null))
        };
        let tx = pending
            .lock()
            .ok()
            .and_then(|mut pending| pending.remove(&id));
        if let Some(tx) = tx {
            let _ = tx.send(outcome);
        }
        return;
    }
    let Some(method) = value.get("method").and_then(Value::as_str) else {
        return;
    };
    let session = value
        .get("sessionId")
        .and_then(Value::as_str)
        .map(|id| CdpSession(id.to_owned()));
    let _ = events.send(CdpEvent {
        session,
        method: method.into(),
        params: value.get("params").cloned().unwrap_or(Value::Null),
    });
}
