//! Ollama loopback `/api/chat` streaming backend.

use std::net::{Ipv4Addr, Ipv6Addr};

use forge_core::engine::{EngineErrorKind, EngineEvent, EngineKind, PlanUsage, TokenUsage};
use serde_json::Value;

use crate::backend::{BoxFuture, Capabilities, EngineBackend, Turn, TurnRequest};
use crate::error::EngineError;
use crate::sse::{HttpStreamParser, StreamFailure, endpoint_url, http_client, spawn_http_turn};

const DEFAULT_ENDPOINT: &str = "http://127.0.0.1:11434";

/// Streaming Ollama backend. Its endpoint is loopback-only and construction performs no I/O.
pub struct OllamaBackend {
    client: reqwest::Client,
    model: String,
    chat_url: String,
}

impl OllamaBackend {
    /// Build a backend against the default local Ollama endpoint.
    pub fn new(model: impl Into<String>) -> Result<Self, EngineError> {
        Self::with_endpoint(model.into(), DEFAULT_ENDPOINT)
    }

    /// Build a backend against an explicit loopback endpoint.
    pub fn with_endpoint(model: String, endpoint: &str) -> Result<Self, EngineError> {
        if model.trim().is_empty() {
            return Err(EngineError::Config("model must not be empty".to_string()));
        }
        reject_non_loopback(endpoint)?;
        Ok(OllamaBackend {
            client: http_client()?,
            model,
            chat_url: endpoint_url(endpoint, "/api/chat")?,
        })
    }
}

fn reject_non_loopback(endpoint: &str) -> Result<(), EngineError> {
    let url = reqwest::Url::parse(endpoint)
        .map_err(|error| EngineError::Config(format!("invalid endpoint URL: {error}")))?;
    let Some(host) = url.host_str() else {
        return Err(EngineError::Config(
            "ollama endpoint must have a loopback host".to_string(),
        ));
    };
    let ip_host = host.trim_start_matches('[').trim_end_matches(']');
    let loopback = host.eq_ignore_ascii_case("localhost")
        || ip_host.parse::<Ipv4Addr>().is_ok_and(|ip| ip.is_loopback())
        || ip_host.parse::<Ipv6Addr>().is_ok_and(|ip| ip.is_loopback());
    if loopback {
        Ok(())
    } else {
        Err(EngineError::Config(
            "ollama endpoint must be localhost or a loopback IP".to_string(),
        ))
    }
}

impl EngineBackend for OllamaBackend {
    fn kind(&self) -> EngineKind {
        EngineKind::Ollama
    }

    fn capabilities(&self) -> Capabilities {
        Capabilities {
            streaming_text: true,
            thinking: false,
            tool_calls: false,
            usage: true,
            exact_cost: false,
            resume: false,
            plan_usage: false,
            effort: false,
        }
    }

    fn start_turn<'a>(&'a self, req: TurnRequest) -> BoxFuture<'a, Result<Turn, EngineError>> {
        Box::pin(async move {
            if req.resume.is_some() {
                return Err(EngineError::Unsupported(
                    "ollama backend does not support resume",
                ));
            }
            let model = req.model.unwrap_or_else(|| self.model.clone());
            let body = serde_json::json!({
                "model": model,
                "stream": true,
                "messages": [{ "role": "user", "content": req.prompt }],
            });
            let request = self.client.post(&self.chat_url).json(&body);
            Ok(spawn_http_turn(
                request,
                req.timeouts,
                OllamaStream::default(),
            ))
        })
    }

    fn read_plan_usage<'a>(&'a self) -> BoxFuture<'a, Result<Option<PlanUsage>, EngineError>> {
        Box::pin(async { Ok(None) })
    }
}

#[derive(Default)]
struct OllamaStream {
    buffer: Vec<u8>,
    text: String,
    final_emitted: bool,
    done: bool,
}

impl OllamaStream {
    fn process_line(&mut self, line: &str) -> Result<Vec<EngineEvent>, StreamFailure> {
        if line.trim().is_empty() {
            return Ok(Vec::new());
        }
        let value = match serde_json::from_str::<Value>(line) {
            Ok(value) => value,
            Err(_) => {
                return Ok(vec![EngineEvent::Error {
                    kind: EngineErrorKind::StreamMalformed,
                    message: "malformed Ollama NDJSON line".to_string(),
                    recoverable: true,
                }]);
            }
        };
        if value.get("error").is_some() {
            return Err(StreamFailure::new(
                EngineErrorKind::BackendUnavailable,
                "Ollama returned an error",
            ));
        }

        let mut events = Vec::new();
        if let Some(text) = value
            .get("message")
            .and_then(|message| message.get("content"))
            .and_then(Value::as_str)
            .filter(|text| !text.is_empty())
        {
            self.text.push_str(text);
            events.push(EngineEvent::TextDelta {
                text: text.to_string(),
            });
        }
        if value.get("done").and_then(Value::as_bool) == Some(true) {
            self.done = true;
            events.extend(self.final_events());
            let input_tokens = value.get("prompt_eval_count").and_then(Value::as_u64);
            let output_tokens = value.get("eval_count").and_then(Value::as_u64);
            if input_tokens.is_some() || output_tokens.is_some() {
                events.push(EngineEvent::Usage {
                    usage: TokenUsage {
                        input_tokens,
                        output_tokens,
                        cache_read_tokens: None,
                        cache_write_tokens: None,
                        cost_usd_micros: None,
                    },
                });
            }
        }
        Ok(events)
    }

    fn final_events(&mut self) -> Vec<EngineEvent> {
        if self.final_emitted {
            return Vec::new();
        }
        self.final_emitted = true;
        vec![EngineEvent::TextFinal {
            text: std::mem::take(&mut self.text),
        }]
    }

    fn take_lines(&mut self, chunk: &[u8]) -> Result<Vec<String>, StreamFailure> {
        self.buffer.extend_from_slice(chunk);
        let mut lines = Vec::new();
        while let Some(newline) = self.buffer.iter().position(|byte| *byte == b'\n') {
            let mut line: Vec<u8> = self.buffer.drain(..=newline).collect();
            line.pop();
            if line.last() == Some(&b'\r') {
                line.pop();
            }
            let line = String::from_utf8(line).map_err(|_| {
                StreamFailure::new(
                    EngineErrorKind::StreamMalformed,
                    "Ollama stream is not valid UTF-8",
                )
            })?;
            lines.push(line);
        }
        Ok(lines)
    }

    fn process_lines(&mut self, lines: Vec<String>) -> Result<Vec<EngineEvent>, StreamFailure> {
        let mut events = Vec::new();
        for line in lines {
            events.extend(self.process_line(&line)?);
        }
        Ok(events)
    }
}

impl HttpStreamParser for OllamaStream {
    fn feed_chunk(&mut self, chunk: &[u8]) -> Result<Vec<EngineEvent>, StreamFailure> {
        let lines = self.take_lines(chunk)?;
        self.process_lines(lines)
    }

    fn finish(&mut self) -> Result<Vec<EngineEvent>, StreamFailure> {
        if self.buffer.is_empty() {
            return Ok(Vec::new());
        }
        let line = String::from_utf8(std::mem::take(&mut self.buffer)).map_err(|_| {
            StreamFailure::new(
                EngineErrorKind::StreamMalformed,
                "Ollama stream is not valid UTF-8",
            )
        })?;
        self.process_lines(vec![line])
    }

    fn stream_done(&self) -> bool {
        self.done
    }
}
