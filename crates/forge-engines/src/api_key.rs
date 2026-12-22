//! Redacted non-serializing API key type.

use std::fmt;

use crate::error::EngineError;

/// An API key held only in memory. `Debug` and `Display` are redacted, and the type
/// deliberately has no Serde implementation.
#[derive(Clone)]
pub struct ApiKey(String);

impl ApiKey {
    /// Use a key the user explicitly supplied in this process.
    pub fn explicit(value: impl Into<String>) -> Self {
        ApiKey(value.into())
    }

    /// Read a key from an environment variable only because the caller asked for it.
    pub fn from_env(var: &'static str) -> Result<Self, EngineError> {
        match std::env::var(var) {
            Ok(value) if !value.is_empty() => Ok(ApiKey(value)),
            Ok(_) => Err(EngineError::Config(format!(
                "environment variable {var} is empty"
            ))),
            Err(std::env::VarError::NotPresent) => Err(EngineError::Config(format!(
                "environment variable {var} is not set"
            ))),
            Err(std::env::VarError::NotUnicode(_)) => Err(EngineError::Config(format!(
                "environment variable {var} is not valid Unicode"
            ))),
        }
    }

    /// Expose the key only to the HTTP backend that must place it in a request header.
    pub(crate) fn expose(&self) -> &str {
        &self.0
    }
}

impl fmt::Debug for ApiKey {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("ApiKey(<redacted>)")
    }
}

impl fmt::Display for ApiKey {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("<redacted>")
    }
}
