//! Anthropic Messages API streaming backend.

use forge_core::engine::{EngineErrorKind, EngineEvent, EngineKind, PlanUsage, TokenUsage};
use serde_json::Value;

use crate::api_key::ApiKey;
use crate::backend::{BoxFuture, Capabilities, EngineBackend, Turn, TurnRequest, update_u64};
use crate::error::EngineError;
use crate::sse::{
    HttpStreamParser, SseDecoder, SseFrame, StreamFailure, endpoint_url, http_client,
    spawn_http_turn,
};

const DEFAULT_ENDPOINT: &str = "https://api.anthropic.com";
const ANTHROPIC_VERSION: &str = "2023-06-01";
const DEFAULT_MAX_TOKENS: u64 = 1024;

/// Streaming Anthropic Messages API backend. Construction performs no network I/O.
pub struct AnthropicBackend {
    client: reqwest::Client,
    key: ApiKey,
    model: String,
    messages_url: String,
}

impl AnthropicBackend {
    /// Build a backend from `ANTHROPIC_API_KEY`.
    pub fn from_env(model: impl Into<String>) -> Result<Self, EngineError> {
        Self::with_endpoint(
            ApiKey::from_env("ANTHROPIC_API_KEY")?,
            model.into(),
            DEFAULT_ENDPOINT,
        )
    }

    /// Build a backend against an explicit endpoint. Tests use this for a local mock.
    pub fn with_endpoint(key: ApiKey, model: String, endpoint: &str) -> Result<Self, EngineError> {
        if model.trim().is_empty() {
            return Err(EngineError::Config("model must not be empty".to_string()));
        }
        Ok(AnthropicBackend {
            client: http_client()?,
            key,
            model,
            messages_url: endpoint_url(endpoint, "/v1/messages")?,
        })
    }
}

impl EngineBackend for AnthropicBackend {
    fn kind(&self) -> EngineKind {
        EngineKind::AnthropicApi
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
                    "anthropic api backend does not support resume",
                ));
            }
            let model = req.model.unwrap_or_else(|| self.model.clone());
            let body = serde_json::json!({
                "model": model,
                "max_tokens": DEFAULT_MAX_TOKENS,
                "stream": true,
                "messages": [{ "role": "user", "content": req.prompt }],
            });
            let request = self
                .client
                .post(&self.messages_url)
                .header("x-api-key", self.key.expose())
                .header("anthropic-version", ANTHROPIC_VERSION)
                .json(&body);
            Ok(spawn_http_turn(
                request,
                req.timeouts,
                AnthropicStream::default(),
            ))
        })
    }

    fn read_plan_usage<'a>(&'a self) -> BoxFuture<'a, Result<Option<PlanUsage>, EngineError>> {
        Box::pin(async { Ok(None) })
    }
}

#[derive(Default)]
struct AnthropicStream {
    decoder: SseDecoder,
    text: String,
    input_tokens: Option<u64>,
    output_tokens: Option<u64>,
    cache_read_tokens: Option<u64>,
    cache_write_tokens: Option<u64>,
    final_emitted: bool,
    done: bool,
}

impl AnthropicStream {
    fn process_frame(&mut self, data: &str) -> Result<Vec<EngineEvent>, StreamFailure> {
        let value = match serde_json::from_str::<Value>(data) {
            Ok(value) => value,
            Err(_) => {
                return Ok(vec![EngineEvent::Error {
                    kind: EngineErrorKind::StreamMalformed,
                    message: "malformed Anthropic SSE JSON frame".to_string(),
                    recoverable: true,
                }]);
            }
        };
        match value.get("type").and_then(Value::as_str) {
            Some("message_start") => {
                let usage = value
                    .get("message")
                    .and_then(|message| message.get("usage"));
                Ok(usage
                    .and_then(|usage| self.update_usage(usage))
                    .into_iter()
                    .collect())
            }
            Some("content_block_delta") => {
                let delta = value.get("delta");
                if delta
                    .and_then(|delta| delta.get("type"))
                    .and_then(Value::as_str)
                    != Some("text_delta")
                {
                    return Ok(Vec::new());
                }
                let Some(text) = delta
                    .and_then(|delta| delta.get("text"))
                    .and_then(Value::as_str)
                else {
                    return Ok(Vec::new());
                };
                self.text.push_str(text);
                Ok(vec![EngineEvent::TextDelta {
                    text: text.to_string(),
                }])
            }
            Some("message_delta") => {
                let usage = value.get("usage");
                Ok(usage
                    .and_then(|usage| self.update_usage(usage))
                    .into_iter()
                    .collect())
            }
            Some("message_stop") => {
                self.done = true;
                Ok(self.final_events())
            }
            Some("error") => {
                let error_type = value
                    .get("error")
                    .and_then(|error| error.get("type"))
                    .and_then(Value::as_str)
                    .unwrap_or("api_error");
                let kind = match error_type {
                    "authentication_error" | "permission_error" => EngineErrorKind::Auth,
                    "rate_limit_error" => EngineErrorKind::RateLimited,
                    "overloaded_error" => EngineErrorKind::BackendUnavailable,
                    _ => EngineErrorKind::Io,
                };
                Err(StreamFailure::new(
                    kind,
                    "Anthropic API returned an error frame",
                ))
            }
            _ => Ok(Vec::new()),
        }
    }

    fn update_usage(&mut self, usage: &Value) -> Option<EngineEvent> {
        let mut changed = false;
        changed |= update_u64(
            &mut self.input_tokens,
            usage.get("input_tokens").and_then(Value::as_u64),
        );
        changed |= update_u64(
            &mut self.output_tokens,
            usage.get("output_tokens").and_then(Value::as_u64),
        );
        changed |= update_u64(
            &mut self.cache_read_tokens,
            usage.get("cache_read_input_tokens").and_then(Value::as_u64),
        );
        changed |= update_u64(
            &mut self.cache_write_tokens,
            usage
                .get("cache_creation_input_tokens")
                .and_then(Value::as_u64),
        );
        changed.then_some(EngineEvent::Usage {
            usage: TokenUsage {
                input_tokens: self.input_tokens,
                output_tokens: self.output_tokens,
                cache_read_tokens: self.cache_read_tokens,
                cache_write_tokens: self.cache_write_tokens,
                cost_usd_micros: None,
            },
        })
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

    fn process_frames(
        &mut self,
        frames: Result<Vec<SseFrame>, crate::sse::SseError>,
    ) -> Result<Vec<EngineEvent>, StreamFailure> {
        let frames = frames.map_err(|error| {
            StreamFailure::new(EngineErrorKind::StreamMalformed, error.to_string())
        })?;
        let mut events = Vec::new();
        for frame in frames {
            match frame {
                SseFrame::Done => self.done = true,
                SseFrame::Event { data, .. } => events.extend(self.process_frame(&data)?),
            }
        }
        Ok(events)
    }
}

impl HttpStreamParser for AnthropicStream {
    fn feed_chunk(&mut self, chunk: &[u8]) -> Result<Vec<EngineEvent>, StreamFailure> {
        let frames = self.decoder.feed_chunk(chunk);
        self.process_frames(frames)
    }

    fn finish(&mut self) -> Result<Vec<EngineEvent>, StreamFailure> {
        let frames = self.decoder.finish();
        self.process_frames(frames)
    }

    fn stream_done(&self) -> bool {
        self.done || self.decoder.is_done()
    }
}
