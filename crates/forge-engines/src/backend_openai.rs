//! OpenAI chat completions streaming backend.

use forge_core::engine::{EngineErrorKind, EngineEvent, EngineKind, PlanUsage, TokenUsage};
use serde_json::Value;

use crate::api_key::ApiKey;
use crate::backend::{BoxFuture, Capabilities, EngineBackend, Turn, TurnRequest, update_u64};
use crate::error::EngineError;
use crate::sse::{
    HttpStreamParser, SseDecoder, SseFrame, StreamFailure, endpoint_url, http_client,
    spawn_http_turn,
};

const DEFAULT_ENDPOINT: &str = "https://api.openai.com";

/// Streaming OpenAI chat completions backend. Construction performs no network I/O.
pub struct OpenAiBackend {
    client: reqwest::Client,
    key: ApiKey,
    model: String,
    chat_url: String,
}

impl OpenAiBackend {
    /// Build a backend from `OPENAI_API_KEY`.
    pub fn from_env(model: impl Into<String>) -> Result<Self, EngineError> {
        Self::with_endpoint(
            ApiKey::from_env("OPENAI_API_KEY")?,
            model.into(),
            DEFAULT_ENDPOINT,
        )
    }

    /// Build a backend against an explicit endpoint. Tests use this for a local mock.
    pub fn with_endpoint(key: ApiKey, model: String, endpoint: &str) -> Result<Self, EngineError> {
        if model.trim().is_empty() {
            return Err(EngineError::Config("model must not be empty".to_string()));
        }
        Ok(OpenAiBackend {
            client: http_client()?,
            key,
            model,
            chat_url: endpoint_url(endpoint, "/v1/chat/completions")?,
        })
    }
}

impl EngineBackend for OpenAiBackend {
    fn kind(&self) -> EngineKind {
        EngineKind::OpenAiApi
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
                    "openai api backend does not support resume",
                ));
            }
            let model = req.model.unwrap_or_else(|| self.model.clone());
            let body = serde_json::json!({
                "model": model,
                "stream": true,
                "stream_options": { "include_usage": true },
                "messages": [{ "role": "user", "content": req.prompt }],
            });
            let request = self
                .client
                .post(&self.chat_url)
                .header("authorization", format!("Bearer {}", self.key.expose()))
                .json(&body);
            Ok(spawn_http_turn(
                request,
                req.timeouts,
                OpenAiStream::default(),
            ))
        })
    }

    fn read_plan_usage<'a>(&'a self) -> BoxFuture<'a, Result<Option<PlanUsage>, EngineError>> {
        Box::pin(async { Ok(None) })
    }
}

#[derive(Default)]
struct OpenAiStream {
    decoder: SseDecoder,
    text: String,
    input_tokens: Option<u64>,
    output_tokens: Option<u64>,
    cache_read_tokens: Option<u64>,
    final_emitted: bool,
    done: bool,
}

impl OpenAiStream {
    fn process_frame(&mut self, data: &str) -> Result<Vec<EngineEvent>, StreamFailure> {
        let value = match serde_json::from_str::<Value>(data) {
            Ok(value) => value,
            Err(_) => {
                return Ok(vec![EngineEvent::Error {
                    kind: EngineErrorKind::StreamMalformed,
                    message: "malformed OpenAI SSE JSON frame".to_string(),
                    recoverable: true,
                }]);
            }
        };
        if value.get("error").is_some() {
            return Err(self.error_frame(&value));
        }

        let mut events = match value.get("type").and_then(Value::as_str) {
            Some("response.output_text.delta") => self.responses_text_delta(&value),
            Some("response.output_text.done") => self.responses_text_done(&value),
            Some("response.completed") => self.responses_completed(&value),
            Some("response.failed") | Some("error") => return Err(self.error_frame(&value)),
            Some(_) => Vec::new(),
            None => self.chat_completion_chunk(&value),
        };
        if let Some(usage) = value.get("usage") {
            events.extend(self.update_usage(usage));
        }
        Ok(events)
    }

    fn chat_completion_chunk(&mut self, value: &Value) -> Vec<EngineEvent> {
        let mut events = Vec::new();
        let Some(choices) = value.get("choices").and_then(Value::as_array) else {
            return events;
        };
        for choice in choices {
            if let Some(text) = choice
                .get("delta")
                .and_then(|delta| delta.get("content"))
                .and_then(Value::as_str)
                .filter(|text| !text.is_empty())
            {
                self.text.push_str(text);
                events.push(EngineEvent::TextDelta {
                    text: text.to_string(),
                });
            }
            if choice
                .get("finish_reason")
                .and_then(Value::as_str)
                .is_some()
            {
                events.extend(self.final_events());
            }
        }
        events
    }

    fn responses_text_delta(&mut self, value: &Value) -> Vec<EngineEvent> {
        let Some(text) = value.get("delta").and_then(Value::as_str) else {
            return Vec::new();
        };
        self.text.push_str(text);
        vec![EngineEvent::TextDelta {
            text: text.to_string(),
        }]
    }

    fn responses_text_done(&mut self, value: &Value) -> Vec<EngineEvent> {
        if let Some(text) = value.get("text").and_then(Value::as_str) {
            self.text = text.to_string();
        }
        self.final_events()
    }

    fn responses_completed(&mut self, value: &Value) -> Vec<EngineEvent> {
        let mut events = self.final_events();
        if let Some(usage) = value
            .get("response")
            .and_then(|response| response.get("usage"))
        {
            events.extend(self.update_usage(usage));
        }
        self.done = true;
        events
    }

    fn error_frame(&self, value: &Value) -> StreamFailure {
        let error_type = value
            .get("error")
            .and_then(|error| error.get("type"))
            .or_else(|| value.get("type"))
            .and_then(Value::as_str)
            .unwrap_or("api_error");
        let kind = match error_type {
            "authentication_error" | "invalid_api_key" | "permission_error" => {
                EngineErrorKind::Auth
            }
            "rate_limit_error" | "rate_limit_exceeded" => EngineErrorKind::RateLimited,
            "server_error" | "overloaded_error" => EngineErrorKind::BackendUnavailable,
            _ => EngineErrorKind::Io,
        };
        StreamFailure::new(kind, "OpenAI API returned an error frame")
    }

    fn update_usage(&mut self, usage: &Value) -> Option<EngineEvent> {
        let mut changed = false;
        changed |= update_u64(
            &mut self.input_tokens,
            usage
                .get("prompt_tokens")
                .or_else(|| usage.get("input_tokens"))
                .and_then(Value::as_u64),
        );
        changed |= update_u64(
            &mut self.output_tokens,
            usage
                .get("completion_tokens")
                .or_else(|| usage.get("output_tokens"))
                .and_then(Value::as_u64),
        );
        changed |= update_u64(
            &mut self.cache_read_tokens,
            usage
                .get("prompt_tokens_details")
                .and_then(|details| details.get("cached_tokens"))
                .or_else(|| {
                    usage
                        .get("input_tokens_details")
                        .and_then(|details| details.get("cached_tokens"))
                })
                .and_then(Value::as_u64),
        );
        changed.then_some(EngineEvent::Usage {
            usage: TokenUsage {
                input_tokens: self.input_tokens,
                output_tokens: self.output_tokens,
                cache_read_tokens: self.cache_read_tokens,
                cache_write_tokens: None,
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

impl HttpStreamParser for OpenAiStream {
    fn feed_chunk(&mut self, chunk: &[u8]) -> Result<Vec<EngineEvent>, StreamFailure> {
        let frames = self.decoder.feed_chunk(chunk);
        self.process_frames(frames)
    }

    fn finish(&mut self) -> Result<Vec<EngineEvent>, StreamFailure> {
        let frames = self.decoder.finish();
        let mut events = self.process_frames(frames)?;
        if self.done {
            events.extend(self.final_events());
        }
        Ok(events)
    }

    fn stream_done(&self) -> bool {
        self.done || self.decoder.is_done()
    }
}
