//! Error type for every engine backend failure.

/// Errors from detection, launch construction, process supervision and API backends.
#[derive(Debug, thiserror::Error)]
pub enum EngineError {
    #[error("engine paths: {0}")]
    Paths(#[from] forge_paths::PathsError),
    #[error("spawn: {0}")]
    Spawn(#[source] std::io::Error),
    /// The process misbehaved or ended unexpectedly.
    #[error("process: {0}")]
    Process(String),
    /// The output stream could not be parsed.
    #[error("parse: {0}")]
    Parse(String),
    /// An HTTP backend failed. The message is sanitized: no Authorization header,
    /// API key, request body or full response body.
    #[error("http: {0}")]
    Http(String),
    #[error("configuration: {0}")]
    Config(String),
    #[error("unsupported: {0}")]
    Unsupported(&'static str),
}
