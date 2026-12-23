//! Parser for Claude Code `--output-format stream-json` stdout.
//!
//! Shape:
//! - `system`/`init` carries `session_id` (also the `--resume` token).
//! - `stream_event` wraps Anthropic API stream events; `content_block_delta` carries
//!   `text_delta`/`thinking_delta` text.
//! - `assistant` lines are assembled message snapshots; `text`/`thinking` blocks become
//!   final events, `tool_use` blocks become tool call starts.
//! - `user` lines carry `tool_result` blocks, the tool call ends.
//! - `rate_limit_event` carries plan utilization windows.
//! - `result` carries cumulative usage, exact `total_cost_usd` and, per model, the context
//!   window the engine really used (`modelUsage.<model>.contextWindow`).

use forge_core::engine::{
    EngineErrorKind, EngineEvent, EngineKind, EngineSessionId, PlanUsage, PlanWindow, ResumeToken,
    TokenUsage, ToolSummary,
};
use serde_json::Value;

use crate::stream_parser::{ParseError, StreamParser};

fn context_tokens(usage: &Value) -> Option<u64> {
    let field = |key: &str| usage.get(key).and_then(Value::as_u64);
    let input = field("input_tokens")?;
    Some(
        input
            + field("cache_read_input_tokens").unwrap_or(0)
            + field("cache_creation_input_tokens").unwrap_or(0),
    )
}

/// Parser for one Claude Code NDJSON stream.
#[derive(Debug, Default)]
pub struct ClaudeParser {
    models: Vec<String>,
    context: Option<u64>,
}

impl ClaudeParser {
    pub fn new() -> Self {
        Self::default()
    }

    fn reported_window(&self, result: &Value) -> Option<u64> {
        let usage = result.get("modelUsage")?.as_object()?;
        let window = |entry: &Value| {
            entry
                .get("contextWindow")
                .and_then(Value::as_u64)
                .filter(|window| *window > 0)
        };
        let named = self
            .models
            .iter()
            .rev()
            .find_map(|model| usage.get(model))
            .or_else(|| {
                self.models.iter().rev().find_map(|model| {
                    usage
                        .iter()
                        .find(|(key, _)| key.split('[').next() == Some(model.as_str()))
                        .map(|(_, entry)| entry)
                })
            });
        match named {
            Some(entry) => window(entry),
            None if usage.len() == 1 => usage.values().next().and_then(window),
            None => None,
        }
    }
}

fn err_event(message: impl Into<String>) -> EngineEvent {
    EngineEvent::Error {
        kind: EngineErrorKind::StreamMalformed,
        message: message.into(),
        recoverable: true,
    }
}

fn fatal(message: impl Into<String>) -> ParseError {
    ParseError::new(format!("claude: {}", message.into()))
}

fn required_str<'v>(v: &'v Value, key: &str) -> Result<&'v str, ParseError> {
    v.get(key)
        .and_then(Value::as_str)
        .ok_or_else(|| fatal(format!("missing or non-string field `{key}`")))
}

fn required_obj<'v>(v: &'v Value, key: &str) -> Result<&'v Value, ParseError> {
    v.get(key)
        .ok_or_else(|| fatal(format!("missing field `{key}`")))
}

fn summary_of_json(v: &Value) -> ToolSummary {
    let text = match v {
        Value::String(s) => s.clone(),
        other => other.to_string(),
    };
    ToolSummary::truncate(&text)
}

/// Extracts human-readable text out of a tool_result content value, which can be a
/// plain string or an array of content blocks.
fn tool_result_text(v: &Value) -> String {
    match v {
        Value::String(s) => s.clone(),
        Value::Array(items) => items
            .iter()
            .filter_map(|item| item.get("text").and_then(Value::as_str))
            .collect::<Vec<_>>()
            .join(""),
        other => other.to_string(),
    }
}

impl StreamParser for ClaudeParser {
    fn feed_line(&mut self, line: &[u8]) -> Result<Vec<EngineEvent>, ParseError> {
        let text = match std::str::from_utf8(line) {
            Ok(t) => t,
            Err(e) => return Ok(vec![err_event(format!("invalid UTF-8 in stream: {e}"))]),
        };
        let v: Value = match serde_json::from_str(text) {
            Ok(v) => v,
            Err(e) => return Ok(vec![err_event(format!("malformed JSON line: {e}"))]),
        };
        let ty = v.get("type").and_then(Value::as_str).unwrap_or("");
        let mut out = Vec::new();
        match ty {
            "system" => {
                let subtype = v.get("subtype").and_then(Value::as_str).unwrap_or("");
                if subtype == "init" {
                    let session_id = required_str(&v, "session_id")?;
                    self.models = v
                        .get("model")
                        .and_then(Value::as_str)
                        .map(str::to_owned)
                        .into_iter()
                        .collect();
                    out.push(EngineEvent::SessionStarted {
                        engine: EngineKind::Claude,
                        session_id: EngineSessionId::new(session_id),
                        resume: Some(ResumeToken::new(session_id)),
                        model: v.get("model").and_then(Value::as_str).map(str::to_string),
                    });
                } else {
                    tracing::debug!(subtype, "ignoring claude system event");
                }
            }
            "stream_event" => {
                let event = required_obj(&v, "event")?;
                let inner_ty = event.get("type").and_then(Value::as_str).unwrap_or("");
                if inner_ty == "content_block_delta" {
                    let delta = required_obj(event, "delta")?;
                    match delta.get("type").and_then(Value::as_str).unwrap_or("") {
                        "text_delta" => {
                            let t = required_str(delta, "text")?;
                            if !t.is_empty() {
                                out.push(EngineEvent::TextDelta {
                                    text: t.to_string(),
                                });
                            }
                        }
                        "thinking_delta" => {
                            let t = required_str(delta, "thinking")?;
                            if !t.is_empty() {
                                out.push(EngineEvent::ThinkingDelta {
                                    text: t.to_string(),
                                });
                            }
                        }
                        other => {
                            tracing::debug!(other, "ignoring claude delta type");
                        }
                    }
                } else {
                    tracing::debug!(inner_ty, "ignoring claude stream event");
                }
            }
            "assistant" => {
                let message = required_obj(&v, "message")?;
                let content = message
                    .get("content")
                    .and_then(Value::as_array)
                    .ok_or_else(|| fatal("assistant message missing content array"))?;
                for block in content {
                    match block.get("type").and_then(Value::as_str).unwrap_or("") {
                        "text" => {
                            let t = required_str(block, "text")?;
                            if !t.is_empty() {
                                out.push(EngineEvent::TextFinal {
                                    text: t.to_string(),
                                });
                            }
                        }
                        "thinking" => {
                            let t = required_str(block, "thinking")?;
                            if !t.is_empty() {
                                out.push(EngineEvent::ThinkingFinal {
                                    text: t.to_string(),
                                });
                            }
                        }
                        "tool_use" => {
                            let id = required_str(block, "id")?.to_string();
                            let name = required_str(block, "name")?.to_string();
                            let input = block.get("input").cloned().unwrap_or(Value::Null);
                            out.push(EngineEvent::ToolCallStarted {
                                id,
                                name,
                                input_summary: summary_of_json(&input),
                            });
                        }
                        other => {
                            tracing::debug!(other, "ignoring claude assistant block");
                        }
                    }
                }
                if let Some(tokens) = message.get("usage").and_then(context_tokens) {
                    let own = v.get("parent_tool_use_id").is_none_or(Value::is_null);
                    if own {
                        out.push(EngineEvent::ContextUsed {
                            tokens,
                            window: None,
                        });
                        self.context = Some(tokens);
                        if let Some(model) = message.get("model").and_then(Value::as_str)
                            && !self.models.iter().any(|known| known == model)
                        {
                            self.models.insert(0, model.to_owned());
                        }
                    }
                }
            }
            "user" => {
                let message = required_obj(&v, "message")?;
                if let Some(content) = message.get("content").and_then(Value::as_array) {
                    for block in content {
                        if block.get("type").and_then(Value::as_str) == Some("tool_result") {
                            let id = required_str(block, "tool_use_id")?.to_string();
                            let output = block
                                .get("content")
                                .map(tool_result_text)
                                .unwrap_or_default();
                            out.push(EngineEvent::ToolCallEnded {
                                id,
                                is_error: block
                                    .get("is_error")
                                    .and_then(Value::as_bool)
                                    .unwrap_or(false),
                                output_summary: Some(ToolSummary::truncate(&output)),
                            });
                        }
                    }
                }
            }
            "rate_limit_event" => {
                let info = required_obj(&v, "rate_limit_info")?;
                let windows = info
                    .get("unifiedWindows")
                    .and_then(Value::as_object)
                    .map(|obj| {
                        obj.iter()
                            .filter_map(|(name, w)| {
                                let utilization = w.get("utilization")?.as_f64()?;
                                Some(PlanWindow {
                                    name: name.clone(),
                                    used_percent: Some(
                                        (utilization * 100.0).round().clamp(0.0, 100.0) as u8,
                                    ),
                                    used_units: None,
                                    limit_units: None,
                                    unit: None,
                                    resets_at_ms: w
                                        .get("resetsAt")
                                        .and_then(Value::as_u64)
                                        .and_then(|s| s.checked_mul(1000))
                                        .and_then(|ms| i64::try_from(ms).ok()),
                                })
                            })
                            .collect()
                    })
                    .unwrap_or_default();
                out.push(EngineEvent::PlanUsage {
                    usage: PlanUsage {
                        engine: EngineKind::Claude,
                        agent: None,
                        captured_at_ms: forge_core::now_ms(),
                        windows,
                    },
                });
            }
            "result" => {
                let usage = required_obj(&v, "usage")?;
                if let (Some(tokens), Some(window)) = (self.context, self.reported_window(&v)) {
                    out.push(EngineEvent::ContextUsed {
                        tokens,
                        window: Some(window),
                    });
                }
                // Float dollars to integer microdollars; rounding absorbs binary
                // representation error (0.003844 * 1e6 is 3843.9999…). Negative or
                // non-finite costs are not a cost.
                let cost = v
                    .get("total_cost_usd")
                    .and_then(Value::as_f64)
                    .filter(|usd| usd.is_finite() && *usd >= 0.0)
                    .map(|usd| (usd * 1_000_000.0).round() as u64);
                out.push(EngineEvent::Usage {
                    usage: TokenUsage {
                        input_tokens: usage.get("input_tokens").and_then(Value::as_u64),
                        output_tokens: usage.get("output_tokens").and_then(Value::as_u64),
                        cache_read_tokens: usage
                            .get("cache_read_input_tokens")
                            .and_then(Value::as_u64),
                        cache_write_tokens: usage
                            .get("cache_creation_input_tokens")
                            .and_then(Value::as_u64),
                        cost_usd_micros: cost,
                    },
                });
                if v.get("is_error").and_then(Value::as_bool).unwrap_or(false) {
                    let message = v
                        .get("result")
                        .and_then(Value::as_str)
                        .unwrap_or("claude result is_error")
                        .to_string();
                    out.push(EngineEvent::Error {
                        kind: EngineErrorKind::Process,
                        message,
                        recoverable: false,
                    });
                }
            }
            other => {
                tracing::debug!(other, "ignoring unknown claude event type");
            }
        }
        Ok(out)
    }

    fn finish(&mut self) -> Result<Vec<EngineEvent>, ParseError> {
        Ok(Vec::new())
    }
}
