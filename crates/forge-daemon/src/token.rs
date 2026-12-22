//! The shared secret that every client must present first.

use std::fmt;
use std::io::{ErrorKind, Write};

use forge_paths::DataDir;

use crate::DaemonError;

const TOKEN_BYTES: usize = 32;

/// 32 random bytes as 64 lowercase hex characters. Never logged; `Debug` redacts it.
#[derive(Clone)]
pub struct Token(String);

impl fmt::Debug for Token {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("Token(***)")
    }
}

impl Token {
    /// Read `<data>/ipc/token`, creating it if it is missing or malformed.
    pub fn load_or_create(data: &DataDir) -> Result<Self, DaemonError> {
        data.ipc_dir()?;
        match Self::load(data) {
            Ok(token) => Ok(token),
            Err(DaemonError::Io(err)) if err.kind() == ErrorKind::NotFound => Self::create(data),
            Err(DaemonError::Token(_)) => Self::create(data),
            Err(err) => Err(err),
        }
    }

    /// Read the existing token; `Io(NotFound)` when no daemon ever ran here.
    pub fn load(data: &DataDir) -> Result<Self, DaemonError> {
        let text = std::fs::read_to_string(data.token_path())?;
        let text = text.trim();
        if text.len() == TOKEN_BYTES * 2 && text.bytes().all(|b| b.is_ascii_hexdigit()) {
            Ok(Self(text.to_ascii_lowercase()))
        } else {
            Err(DaemonError::Token("token file is malformed".into()))
        }
    }

    fn create(data: &DataDir) -> Result<Self, DaemonError> {
        let mut bytes = [0u8; TOKEN_BYTES];
        getrandom::fill(&mut bytes).map_err(|err| DaemonError::Token(err.to_string()))?;
        let hex: String = bytes.iter().map(|b| format!("{b:02x}")).collect();
        let path = data.token_path();
        let tmp = path.with_extension("tmp");
        {
            let mut options = std::fs::OpenOptions::new();
            // A stale temp file (crash, or a planted file) is removed first; `create_new`
            // then guarantees we write a file we made, with the mode we chose.
            match std::fs::remove_file(&tmp) {
                Ok(()) => {}
                Err(err) if err.kind() == ErrorKind::NotFound => {}
                Err(err) => return Err(err.into()),
            }
            options.write(true).create_new(true);
            #[cfg(unix)]
            {
                use std::os::unix::fs::OpenOptionsExt;
                options.mode(0o600);
            }
            let mut file = options.open(&tmp)?;
            file.write_all(hex.as_bytes())?;
            file.sync_all()?;
        }
        std::fs::rename(&tmp, &path)?;
        Ok(Self(hex))
    }

    /// Constant-time comparison with a token a client sent.
    pub fn matches(&self, other: &str) -> bool {
        let a = self.0.as_bytes();
        let b = other.as_bytes();
        if a.len() != b.len() {
            return false;
        }
        a.iter().zip(b).fold(0u8, |acc, (x, y)| acc | (x ^ y)) == 0
    }

    /// The secret text, for the client's `Hello`. Do not log it.
    pub fn expose(&self) -> &str {
        &self.0
    }
}
