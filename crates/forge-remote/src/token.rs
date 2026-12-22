use base64::Engine;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use forge_core::ipc_remote::DeviceId;
use sha2::{Digest, Sha256};
use subtle::ConstantTimeEq;
use zeroize::Zeroizing;

use crate::RemoteError;

pub struct DeviceToken(String);

impl DeviceToken {
    pub fn expose(&self) -> &str {
        &self.0
    }
}

impl std::fmt::Debug for DeviceToken {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("[token]")
    }
}

pub const SECRET_BYTES: usize = 32;
const SECRET_CHARS: usize = 43;
const DUMMY_SHA: &str = "0000000000000000000000000000000000000000000000000000000000000000";

pub fn random_text(bytes: usize) -> Result<Zeroizing<String>, RemoteError> {
    let mut raw = Zeroizing::new(vec![0u8; bytes]);
    getrandom::fill(&mut raw)
        .map_err(|err| RemoteError::Listen(format!("the system random source failed: {err}")))?;
    Ok(Zeroizing::new(URL_SAFE_NO_PAD.encode(raw.as_slice())))
}

pub fn sha_hex(text: &str) -> String {
    Sha256::digest(text.as_bytes())
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect()
}

pub fn mint() -> Result<(String, String), RemoteError> {
    let secret = random_text(SECRET_BYTES)?;
    let sha = sha_hex(&secret);
    Ok((secret.to_string(), sha))
}

pub fn cookie_value(device: DeviceId, secret: &str) -> DeviceToken {
    DeviceToken(format!("{}.{secret}", device.0))
}

pub fn parse(cookie: &str) -> Option<(DeviceId, &str)> {
    let (id, secret) = cookie.split_once('.')?;
    if id.is_empty() || id.len() > 18 || !id.bytes().all(|byte| byte.is_ascii_digit()) {
        return None;
    }
    let id: i64 = id.parse().ok()?;
    let well_formed = secret.len() == SECRET_CHARS
        && secret
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || byte == b'-' || byte == b'_');
    (id > 0 && well_formed).then_some((DeviceId(id), secret))
}

pub fn matches(secret: &str, sha_hex_stored: &str) -> bool {
    let computed = sha_hex(secret);
    let stored = if sha_hex_stored.len() == computed.len() {
        sha_hex_stored
    } else {
        DUMMY_SHA
    };
    let same: bool = computed.as_bytes().ct_eq(stored.as_bytes()).into();
    same && stored.len() == sha_hex_stored.len()
}

pub fn dummy_match(secret: &str) -> bool {
    matches(secret, DUMMY_SHA)
}

pub fn same_secret(left: &str, right: &str) -> bool {
    left.len() == right.len() && bool::from(left.as_bytes().ct_eq(right.as_bytes()))
}
