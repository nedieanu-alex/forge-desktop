//! Stream parser contract: pure state machines at the boundary between untyped engine
//! output and the typed event model.

use forge_core::engine::EngineEvent;

/// A parser for one engine's output stream. Fed one stdout line at a time; pure and
/// snapshot-testable without processes. Unknown items are ignored with tracing,
/// malformed input becomes typed error events, fatal errors end the turn.
pub trait StreamParser: Send + 'static {
    /// Consume one complete stdout line (without the newline).
    fn feed_line(&mut self, line: &[u8]) -> Result<Vec<EngineEvent>, ParseError>;
    /// End of stream: flush any pending state.
    fn finish(&mut self) -> Result<Vec<EngineEvent>, ParseError>;
}

pub type ParserFactory = fn() -> Box<dyn StreamParser>;

#[derive(Debug, thiserror::Error)]
#[error("{0}")]
pub struct ParseError(pub(crate) String);

impl ParseError {
    pub fn new(message: impl Into<String>) -> Self {
        ParseError(message.into())
    }
}
