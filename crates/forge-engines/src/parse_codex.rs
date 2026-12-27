//! Parser for `codex exec --json` stdout.
//!
//! Shape:
//! - `thread.started` carries `thread_id`, the `exec resume` token.
//! - `item.started`/`item.completed` wrap typed items: `command_execution` is a tool call
//!   (input is the command string, output the aggregated output), `agent_message` is final
//!   text, `reasoning` is final thinking, `mcp_tool_call` and `web_search` are tool calls.
//! - `turn.completed` carries cumulative usage. There is no cost field anywhere in exec
//!   output, so cost stays `None`.

use forge_core::engine::{
    EngineErrorKind, EngineEvent, EngineKind, EngineSessionId, ResumeToken, TokenUsage, ToolSummary,
};
use serde_json::Value;

use crate::stream_parser::{ParseError, StreamParser};

/// Parser for one codex exec NDJSON stream. Every line is self-describing, so it keeps
/// no state between lines.
#[derive(Debug, Default)]
pub struct CodexParser;

impl CodexParser {
    pub fn new() -> Self {
        Self
    }
}

fn fatal(message: impl Into<String>) -> ParseError {
    ParseError::new(format!("codex: {}", message.into()))
}

fn required_str<'v>(v: &'v Value, key: &str) -> Result<&'v str, ParseError> {
    v.get(key)
        .and_then(Value::as_str)
        .ok_or_else(|| fatal(format!("missing or non-string field `{key}`")))
}

impl StreamParser for CodexParser {
    fn feed_line(&mut self, line: &[u8]) -> Result<Vec<EngineEvent>, ParseError> {
        let text = match std::str::from_utf8(line) {
            Ok(t) => t,
            Err(e) => {
                return Ok(vec![EngineEvent::Error {
                    kind: EngineErrorKind::StreamMalformed,
                    message: format!("invalid UTF-8 in stream: {e}"),
                    recoverable: true,
                }]);
            }
        };
        let v: Value = match serde_json::from_str(text) {
            Ok(v) => v,
            Err(e) => {
                return Ok(vec![EngineEvent::Error {
                    kind: EngineErrorKind::StreamMalformed,
                    message: format!("malformed JSON line: {e}"),
                    recoverable: true,
                }]);
            }
        };
        let ty = v.get("type").and_then(Value::as_str).unwrap_or("");
        let mut out = Vec::new();
        match ty {
            "thread.started" => {
                let id = required_str(&v, "thread_id")?;
                out.push(EngineEvent::SessionStarted {
                    engine: EngineKind::Codex,
                    session_id: EngineSessionId::new(id),
                    resume: Some(ResumeToken::new(id)),
                    model: None,
                });
            }
            "item.started" | "item.completed" => {
                let item = v
                    .get("item")
                    .ok_or_else(|| fatal(format!("`{ty}` missing item object")))?;
                let item_ty = item.get("type").and_then(Value::as_str).unwrap_or("");
                let id = required_str(item, "id")?.to_string();
                match item_ty {
                    "command_execution" => {
                        if ty == "item.started" {
                            let command = required_str(item, "command")?;
                            out.push(EngineEvent::ToolCallStarted {
                                id,
                                name: "command_execution".to_string(),
                                input_summary: ToolSummary::truncate(command),
                            });
                        } else {
                            let output = item
                                .get("aggregated_output")
                                .and_then(Value::as_str)
                                .unwrap_or("");
                            let exit_code = item.get("exit_code").and_then(Value::as_i64);
                            out.push(EngineEvent::ToolCallEnded {
                                id,
                                is_error: exit_code.is_some_and(|c| c != 0),
                                output_summary: Some(ToolSummary::truncate(output)),
                            });
                        }
                    }
                    "mcp_tool_call" => {
                        let field = |key: &str| item.get(key).and_then(Value::as_str).unwrap_or("");
                        if ty == "item.started" {
                            let input = item.get("arguments").map(Value::to_string);
                            out.push(EngineEvent::ToolCallStarted {
                                id,
                                name: format!("mcp__{}__{}", field("server"), field("tool")),
                                input_summary: ToolSummary::truncate(
                                    input.as_deref().unwrap_or(""),
                                ),
                            });
                        } else {
                            out.push(EngineEvent::ToolCallEnded {
                                id,
                                is_error: field("status") == "failed",
                                output_summary: None,
                            });
                        }
                    }
                    "web_search" => {
                        if ty == "item.completed" {
                            let query = item.get("query").and_then(Value::as_str).unwrap_or("");
                            out.push(EngineEvent::ToolCallStarted {
                                id: id.clone(),
                                name: "web_search".to_string(),
                                input_summary: ToolSummary::truncate(query),
                            });
                            out.push(EngineEvent::ToolCallEnded {
                                id,
                                is_error: false,
                                output_summary: None,
                            });
                        }
                    }
                    "agent_message" => {
                        if ty == "item.completed" {
                            let t = required_str(item, "text")?;
                            if !t.is_empty() {
                                out.push(EngineEvent::TextFinal {
                                    text: t.to_string(),
                                });
                            }
                        }
                    }
                    "reasoning" => {
                        if ty == "item.completed"
                            && let Some(t) = item.get("text").and_then(Value::as_str)
                            && !t.is_empty()
                        {
                            out.push(EngineEvent::ThinkingFinal {
                                text: t.to_string(),
                            });
                        }
                    }
                    other => {
                        tracing::debug!(other, "ignoring codex item type");
                    }
                }
            }
            "turn.completed" => {
                let usage = v
                    .get("usage")
                    .ok_or_else(|| fatal("turn.completed missing usage object"))?;
                out.push(EngineEvent::Usage {
                    usage: TokenUsage {
                        input_tokens: usage.get("input_tokens").and_then(Value::as_u64),
                        output_tokens: usage.get("output_tokens").and_then(Value::as_u64),
                        cache_read_tokens: usage.get("cached_input_tokens").and_then(Value::as_u64),
                        cache_write_tokens: usage
                            .get("cache_write_input_tokens")
                            .and_then(Value::as_u64),
                        cost_usd_micros: None,
                    },
                });
            }
            other => {
                tracing::debug!(other, "ignoring unknown codex event type");
            }
        }
        Ok(out)
    }

    fn finish(&mut self) -> Result<Vec<EngineEvent>, ParseError> {
        Ok(Vec::new())
    }
}
