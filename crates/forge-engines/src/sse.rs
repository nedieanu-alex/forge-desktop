//! Server-sent-events decoding and the shared streaming-turn runner for HTTP backends.

use std::future::Future;
use std::time::Duration;

use forge_core::engine::{EngineErrorKind, EngineEvent, TurnEnd};
use futures_util::StreamExt;
use tokio::sync::{mpsc, oneshot};

use crate::backend::{TimeoutPolicy, Turn, TurnControl, TurnPhase};
use crate::error::EngineError;

/// Build the shared HTTP client without performing network I/O.
pub(crate) fn http_client() -> Result<reqwest::Client, EngineError> {
    reqwest::Client::builder()
        .redirect(reqwest::redirect::Policy::none())
        .build()
        .map_err(|_| EngineError::Config("HTTP client could not be constructed".to_string()))
}

/// Join a validated HTTP(S) base endpoint and an API path without performing I/O.
pub(crate) fn endpoint_url(endpoint: &str, path: &str) -> Result<String, EngineError> {
    let base = endpoint.trim_end_matches('/');
    let parsed = reqwest::Url::parse(base)
        .map_err(|error| EngineError::Config(format!("invalid endpoint URL: {error}")))?;
    if !matches!(parsed.scheme(), "http" | "https") {
        return Err(EngineError::Config(
            "endpoint URL must use http or https".to_string(),
        ));
    }
    let full = format!("{base}{path}");
    reqwest::Url::parse(&full)
        .map_err(|error| EngineError::Config(format!("invalid endpoint URL: {error}")))?;
    Ok(full)
}

/// One complete server-sent-events frame.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SseFrame {
    Event {
        /// The SSE `event` field, when present.
        event: Option<String>,
        /// The joined SSE `data` lines.
        data: String,
    },
    /// The OpenAI terminal sentinel, `data: [DONE]`.
    Done,
}

#[derive(Debug, thiserror::Error)]
pub enum SseError {
    #[error("SSE input is not valid UTF-8")]
    InvalidUtf8,
}

/// Incremental SSE decoder. It tolerates frames split across arbitrary byte chunks.
#[derive(Debug, Default)]
pub struct SseDecoder {
    buffer: Vec<u8>,
    event: Option<String>,
    data: String,
    saw_data: bool,
    done: bool,
}

impl SseDecoder {
    pub fn new() -> Self {
        Self::default()
    }

    /// Feed one arbitrary network chunk and return every frame completed by it.
    pub fn feed_chunk(&mut self, chunk: &[u8]) -> Result<Vec<SseFrame>, SseError> {
        if self.done {
            return Ok(Vec::new());
        }
        self.buffer.extend_from_slice(chunk);
        let mut frames = Vec::new();
        while let Some(newline) = self.buffer.iter().position(|byte| *byte == b'\n') {
            let mut line: Vec<u8> = self.buffer.drain(..=newline).collect();
            line.pop();
            if line.last() == Some(&b'\r') {
                line.pop();
            }
            let line = std::str::from_utf8(&line).map_err(|_| SseError::InvalidUtf8)?;
            if let Some(frame) = self.feed_line(line) {
                frames.push(frame);
            }
            if self.done {
                self.buffer.clear();
                break;
            }
        }
        Ok(frames)
    }

    /// Flush an unterminated final line at end of stream.
    pub fn finish(&mut self) -> Result<Vec<SseFrame>, SseError> {
        let mut frames = Vec::new();
        if !self.buffer.is_empty() {
            let line = std::mem::take(&mut self.buffer);
            let line = std::str::from_utf8(&line).map_err(|_| SseError::InvalidUtf8)?;
            if let Some(frame) = self.feed_line(line) {
                frames.push(frame);
            }
        }
        if let Some(frame) = self.dispatch() {
            frames.push(frame);
        }
        Ok(frames)
    }

    pub fn is_done(&self) -> bool {
        self.done
    }

    fn feed_line(&mut self, line: &str) -> Option<SseFrame> {
        if line.is_empty() {
            return self.dispatch();
        }
        if line.starts_with(':') {
            return None;
        }
        let (field, value) = line.split_once(':').unwrap_or((line, ""));
        let value = value.strip_prefix(' ').unwrap_or(value);
        match field {
            "event" => self.event = Some(value.to_string()),
            "data" => {
                if self.saw_data {
                    self.data.push('\n');
                }
                self.data.push_str(value);
                self.saw_data = true;
            }
            _ => {}
        }
        None
    }

    fn dispatch(&mut self) -> Option<SseFrame> {
        if !self.saw_data {
            self.event = None;
            return None;
        }
        let data = std::mem::take(&mut self.data);
        let event = self.event.take();
        self.saw_data = false;
        if data == "[DONE]" {
            self.done = true;
            Some(SseFrame::Done)
        } else {
            Some(SseFrame::Event { event, data })
        }
    }
}

/// A fatal stream parse failure with the engine-facing error kind already chosen.
pub(crate) struct StreamFailure {
    pub(crate) kind: EngineErrorKind,
    pub(crate) message: String,
}

impl StreamFailure {
    pub(crate) fn new(kind: EngineErrorKind, message: impl Into<String>) -> Self {
        StreamFailure {
            kind,
            message: message.into(),
        }
    }
}

/// Incremental parser for one HTTP response body format.
pub(crate) trait HttpStreamParser: Send + 'static {
    fn feed_chunk(&mut self, chunk: &[u8]) -> Result<Vec<EngineEvent>, StreamFailure>;
    fn finish(&mut self) -> Result<Vec<EngineEvent>, StreamFailure>;
    fn stream_done(&self) -> bool;
}

enum Wait<T> {
    Ready(T),
    Interrupted,
    Idle,
}

async fn wait_for_interrupt(control: &TurnControl) {
    while !control.interrupt_requested() {
        tokio::time::sleep(Duration::from_millis(5)).await;
    }
}

async fn interruptible_wait<F>(future: F, control: &TurnControl, idle: Duration) -> Wait<F::Output>
where
    F: Future,
{
    tokio::pin!(future);
    let interrupt = wait_for_interrupt(control);
    tokio::pin!(interrupt);
    let idle_timer = tokio::time::sleep(idle);
    tokio::pin!(idle_timer);
    tokio::select! {
        output = &mut future => Wait::Ready(output),
        _ = &mut interrupt => Wait::Interrupted,
        _ = &mut idle_timer => Wait::Idle,
    }
}

async fn emit(events: &mpsc::Sender<EngineEvent>, event: EngineEvent) -> bool {
    events.send(event).await.is_ok()
}

async fn emit_all(events: &mpsc::Sender<EngineEvent>, parsed: Vec<EngineEvent>) -> bool {
    for event in parsed {
        if !emit(events, event).await {
            return false;
        }
    }
    true
}

fn status_failure_kind(status: reqwest::StatusCode) -> EngineErrorKind {
    match status.as_u16() {
        401 | 403 => EngineErrorKind::Auth,
        429 => EngineErrorKind::RateLimited,
        500..=599 => EngineErrorKind::BackendUnavailable,
        _ => EngineErrorKind::Io,
    }
}

fn transport_failure_kind(error: &reqwest::Error) -> EngineErrorKind {
    if error.is_connect() {
        EngineErrorKind::BackendUnavailable
    } else {
        EngineErrorKind::Io
    }
}

async fn emit_failure(events: &mpsc::Sender<EngineEvent>, kind: EngineErrorKind, message: String) {
    let _ = emit(
        events,
        EngineEvent::Error {
            kind,
            message,
            recoverable: false,
        },
    )
    .await;
}

async fn finish_parser<P>(
    parser: &mut P,
    events: &mpsc::Sender<EngineEvent>,
) -> Result<bool, TurnEnd>
where
    P: HttpStreamParser,
{
    match parser.finish() {
        Ok(parsed) => Ok(emit_all(events, parsed).await),
        Err(failure) => {
            emit_failure(events, failure.kind, failure.message).await;
            Err(TurnEnd::Failed { kind: failure.kind })
        }
    }
}

async fn run_http_exchange<P>(
    request: reqwest::RequestBuilder,
    control: &TurnControl,
    events: &mpsc::Sender<EngineEvent>,
    idle: Duration,
    parser: &mut P,
) -> TurnEnd
where
    P: HttpStreamParser,
{
    let response = match interruptible_wait(request.send(), control, idle).await {
        Wait::Ready(Ok(response)) => response,
        Wait::Ready(Err(error)) => {
            let kind = transport_failure_kind(&error);
            emit_failure(
                events,
                kind,
                "HTTP request failed before a response".to_string(),
            )
            .await;
            return TurnEnd::Failed { kind };
        }
        Wait::Interrupted => return TurnEnd::Interrupted,
        Wait::Idle => {
            return TurnEnd::TimedOut {
                kind: forge_core::engine::TimeoutKind::Idle,
            };
        }
    };

    let status = response.status();
    if !status.is_success() {
        let kind = status_failure_kind(status);
        let reason = status.canonical_reason().unwrap_or("HTTP error");
        emit_failure(events, kind, format!("HTTP {} {}", status.as_u16(), reason)).await;
        return TurnEnd::Failed { kind };
    }

    let mut body = response.bytes_stream();
    loop {
        let next = interruptible_wait(body.next(), control, idle).await;
        match next {
            Wait::Ready(Some(Ok(chunk))) => {
                match parser.feed_chunk(&chunk) {
                    Ok(parsed) => {
                        if !emit_all(events, parsed).await {
                            return TurnEnd::Failed {
                                kind: EngineErrorKind::Internal,
                            };
                        }
                    }
                    Err(failure) => {
                        emit_failure(events, failure.kind, failure.message).await;
                        return TurnEnd::Failed { kind: failure.kind };
                    }
                }
                if parser.stream_done() {
                    match finish_parser(parser, events).await {
                        Ok(true) => return TurnEnd::Completed { exit_code: None },
                        Ok(false) => {
                            return TurnEnd::Failed {
                                kind: EngineErrorKind::Internal,
                            };
                        }
                        Err(end) => return end,
                    }
                }
            }
            Wait::Ready(Some(Err(_))) => {
                emit_failure(
                    events,
                    EngineErrorKind::Io,
                    "HTTP response stream failed".to_string(),
                )
                .await;
                return TurnEnd::Failed {
                    kind: EngineErrorKind::Io,
                };
            }
            Wait::Ready(None) => match finish_parser(parser, events).await {
                Ok(true) => return TurnEnd::Completed { exit_code: None },
                Ok(false) => {
                    return TurnEnd::Failed {
                        kind: EngineErrorKind::Internal,
                    };
                }
                Err(end) => return end,
            },
            Wait::Interrupted => return TurnEnd::Interrupted,
            Wait::Idle => {
                return TurnEnd::TimedOut {
                    kind: forge_core::engine::TimeoutKind::Idle,
                };
            }
        }
    }
}

async fn execute_http_turn<P>(
    request: reqwest::RequestBuilder,
    control: TurnControl,
    events: mpsc::Sender<EngineEvent>,
    timeouts: TimeoutPolicy,
    mut parser: P,
) -> TurnEnd
where
    P: HttpStreamParser,
{
    match tokio::time::timeout(
        timeouts.ceiling,
        run_http_exchange(request, &control, &events, timeouts.idle, &mut parser),
    )
    .await
    {
        Ok(end) => end,
        Err(_) => TurnEnd::TimedOut {
            kind: forge_core::engine::TimeoutKind::Ceiling,
        },
    }
}

/// Spawn the HTTP exchange behind the common turn shape. The request is cancelled when
/// interrupt wins because the response body future is dropped.
pub(crate) fn spawn_http_turn<P>(
    request: reqwest::RequestBuilder,
    timeouts: TimeoutPolicy,
    parser: P,
) -> Turn
where
    P: HttpStreamParser,
{
    let (event_tx, event_rx) = mpsc::channel(256);
    let (completion_tx, completion_rx) = oneshot::channel();
    let control = TurnControl::new();
    let task_control = control.clone();
    tokio::spawn(async move {
        task_control.set_phase(TurnPhase::Running);
        let end = execute_http_turn(
            request,
            task_control.clone(),
            event_tx.clone(),
            timeouts,
            parser,
        )
        .await;
        task_control.set_phase(TurnPhase::Ended(end));
        let _ = completion_tx.send(Ok(end));
        let _ = event_tx.send(EngineEvent::Exited { outcome: end }).await;
    });
    Turn::new(event_rx, completion_rx, control)
}
