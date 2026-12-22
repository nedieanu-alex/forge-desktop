//! Canonical reduction of engine events for cross-engine comparison.
//!
//! `canonical_events` folds a raw event stream into the semantic facts of the
//! conversation, so two engines answering the same prompt compare equal even though
//! their wire formats, ids and token counts differ:
//! - adjacent text deltas coalesce; a final replaces the deltas it assembles;
//! - volatile engine session ids, tool call ids and models are masked;
//! - usage reduces to presence (token counts legitimately differ across engines);
//! - plan usage drops out entirely: it is account data only some engines even have;
//! - tool output summaries drop out (same reasoning), keeping `is_error`.

use forge_core::engine::{EngineErrorKind, EngineEvent};
use serde::Serialize;

/// One semantic fact of a turn, comparable across engines.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(tag = "t", rename_all = "snake_case")]
pub enum CanonicalEvent {
    /// A session started; engine identity, session id and model are masked.
    Session,
    /// Assistant answer text, with adjacent deltas coalesced.
    Text { text: String },
    /// Assistant thinking text, with adjacent deltas coalesced.
    Thinking { text: String },
    /// A tool call started; the volatile call id is masked.
    ToolCall { name: String, input: String },
    /// A tool call ended; id and output are masked, error state kept.
    ToolEnd { is_error: bool },
    /// Token usage was reported; the numbers themselves are engine-specific.
    Usage,
    Error {
        kind: EngineErrorKind,
        /// Whether the stream can continue after it.
        recoverable: bool,
    },
    /// The process exited; the outcome detail is runner-owned.
    Exited,
}

enum Pending {
    None,
    Text(String),
    Thinking(String),
}

pub fn canonical_events(events: &[EngineEvent]) -> Vec<CanonicalEvent> {
    let mut out = Vec::new();
    let mut pending = Pending::None;
    fn flush(pending: &mut Pending, out: &mut Vec<CanonicalEvent>) {
        match std::mem::replace(pending, Pending::None) {
            Pending::Text(t) if !t.is_empty() => out.push(CanonicalEvent::Text { text: t }),
            Pending::Thinking(t) if !t.is_empty() => {
                out.push(CanonicalEvent::Thinking { text: t });
            }
            _ => {}
        }
    }
    for event in events {
        match event {
            EngineEvent::TextDelta { text } => match &mut pending {
                Pending::Text(buf) => buf.push_str(text),
                _ => {
                    flush(&mut pending, &mut out);
                    pending = Pending::Text(text.clone());
                }
            },
            EngineEvent::TextFinal { text } => {
                // A final replaces the deltas it assembles, so a pending text buffer is
                // dropped, not flushed; a pending thinking buffer still flushes.
                if matches!(pending, Pending::Text(_)) {
                    pending = Pending::None;
                }
                flush(&mut pending, &mut out);
                out.push(CanonicalEvent::Text { text: text.clone() });
            }
            EngineEvent::ThinkingDelta { text } => match &mut pending {
                Pending::Thinking(buf) => buf.push_str(text),
                _ => {
                    flush(&mut pending, &mut out);
                    pending = Pending::Thinking(text.clone());
                }
            },
            EngineEvent::ThinkingFinal { text } => {
                if matches!(pending, Pending::Thinking(_)) {
                    pending = Pending::None;
                }
                flush(&mut pending, &mut out);
                out.push(CanonicalEvent::Thinking { text: text.clone() });
            }
            other => {
                flush(&mut pending, &mut out);
                match other {
                    EngineEvent::SessionStarted { .. } => out.push(CanonicalEvent::Session),
                    EngineEvent::ToolCallStarted {
                        name,
                        input_summary,
                        ..
                    } => out.push(CanonicalEvent::ToolCall {
                        name: name.clone(),
                        input: input_summary.as_str().to_string(),
                    }),
                    EngineEvent::ToolCallEnded { is_error, .. } => {
                        out.push(CanonicalEvent::ToolEnd {
                            is_error: *is_error,
                        });
                    }
                    EngineEvent::Usage { .. } => out.push(CanonicalEvent::Usage),
                    EngineEvent::Error {
                        kind, recoverable, ..
                    } => out.push(CanonicalEvent::Error {
                        kind: *kind,
                        recoverable: *recoverable,
                    }),
                    EngineEvent::Exited { .. } => out.push(CanonicalEvent::Exited),
                    // Plan usage is account data only some engines expose; not part of
                    // the conversation shape being compared. Text and thinking are
                    // handled by the outer match and never reach this arm.
                    EngineEvent::PlanUsage { .. }
                    | EngineEvent::ContextUsed { .. }
                    | EngineEvent::TextDelta { .. }
                    | EngineEvent::TextFinal { .. }
                    | EngineEvent::ThinkingDelta { .. }
                    | EngineEvent::ThinkingFinal { .. } => {}
                }
            }
        }
    }
    flush(&mut pending, &mut out);
    out
}
