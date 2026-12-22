//! Engine registry: detect CLIs, build argv and env per engine, stream parser, resume, interrupt, timeouts.

pub mod acp;
pub mod agent_limits;
pub mod api_key;
pub mod backend;
pub mod backend_anthropic;
pub mod backend_ollama;
pub mod backend_openai;
pub mod canonical;
pub mod catalogue;
pub mod cli_backend;
pub mod codex_limits;
pub mod detect;
pub mod error;
pub mod models;
pub mod modes;
pub mod parse_claude;
pub mod parse_codex;
pub mod parser;
pub mod plan_usage;
pub mod registry;
pub mod resolve;
pub mod runner;
pub mod runner_lines;
pub mod sse;
pub mod stream_parser;
