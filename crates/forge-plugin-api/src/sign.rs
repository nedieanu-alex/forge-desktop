use base64::Engine as _;
use base64::engine::general_purpose::STANDARD;
use ring::digest::{SHA256, digest};
use ring::rand::SystemRandom;
use ring::signature::{ED25519, Ed25519KeyPair, KeyPair, UnparsedPublicKey};

use crate::types::SignatureDecl;

pub const SIGNER_PREFIX: &str = "ed25519:";
pub const SIGNATURE_KEY: &str = "signature";

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum SignError {
    #[error(
        "the signer is not `ed25519:<base64 key>`; copy the public key forge-plugin-sign printed"
    )]
    BadSigner,
    #[error("the signature is not valid base64; run forge-plugin-sign again")]
    BadSignatureText,
    #[error(
        "the signature does not match this manifest, so the plugin changed after it was signed; get a fresh signed copy from its author"
    )]
    Mismatch,
    #[error("could not make a key: {0}")]
    Keygen(String),
    #[error("the key file does not hold an Ed25519 key; make one with forge-plugin-sign keygen")]
    BadKeyFile,
}

pub fn sha256_hex(data: &[u8]) -> String {
    hex(digest(&SHA256, data).as_ref())
}

fn hex(bytes: &[u8]) -> String {
    const DIGITS: &[u8; 16] = b"0123456789abcdef";
    let mut out = String::with_capacity(bytes.len() * 2);
    for byte in bytes {
        out.push(char::from(DIGITS[usize::from(byte >> 4)]));
        out.push(char::from(DIGITS[usize::from(byte & 0x0f)]));
    }
    out
}

pub fn content_digest(files: impl IntoIterator<Item = (String, String)>) -> String {
    let mut files: Vec<(String, String)> = files
        .into_iter()
        .map(|(rel, sha)| (rel.replace('\\', "/"), sha))
        .collect();
    files.sort();
    let mut listing = String::new();
    for (rel, sha) in &files {
        listing.push_str(sha);
        listing.push_str("  ");
        listing.push_str(rel);
        listing.push('\n');
    }
    sha256_hex(listing.as_bytes())
}

pub fn canonical_signed_bytes(table: &toml::Table) -> Vec<u8> {
    let mut out = Vec::new();
    write_table(&mut out, table, true);
    out
}

fn write_string(out: &mut Vec<u8>, text: &str) {
    out.extend(serde_json::to_string(text).unwrap_or_default().into_bytes());
}

fn write_table(out: &mut Vec<u8>, table: &toml::Table, top: bool) {
    let mut entries: Vec<(&String, &toml::Value)> = table
        .iter()
        .filter(|(key, _)| !(top && key.as_str() == SIGNATURE_KEY))
        .collect();
    entries.sort_by(|a, b| a.0.cmp(b.0));
    out.push(b'{');
    for (index, (key, value)) in entries.into_iter().enumerate() {
        if index > 0 {
            out.push(b',');
        }
        write_string(out, key);
        out.push(b':');
        write_value(out, value);
    }
    out.push(b'}');
}

fn write_value(out: &mut Vec<u8>, value: &toml::Value) {
    match value {
        toml::Value::String(text) => write_string(out, text),
        toml::Value::Integer(number) => out.extend(number.to_string().into_bytes()),
        toml::Value::Boolean(flag) => out.extend(flag.to_string().into_bytes()),
        toml::Value::Float(number) => {
            out.extend(format!("{{\"$float\":\"{number}\"}}").into_bytes());
        }
        toml::Value::Datetime(when) => {
            out.extend(format!("{{\"$datetime\":\"{when}\"}}").into_bytes());
        }
        toml::Value::Array(items) => {
            out.push(b'[');
            for (index, item) in items.iter().enumerate() {
                if index > 0 {
                    out.push(b',');
                }
                write_value(out, item);
            }
            out.push(b']');
        }
        toml::Value::Table(table) => write_table(out, table, false),
    }
}

pub fn public_key_text(public: &[u8]) -> String {
    format!("{SIGNER_PREFIX}{}", STANDARD.encode(public))
}

pub fn verify_bytes(signer: &str, value: &str, message: &[u8]) -> Result<(), SignError> {
    let key = signer
        .strip_prefix(SIGNER_PREFIX)
        .and_then(|b64| STANDARD.decode(b64).ok())
        .filter(|key| key.len() == 32)
        .ok_or(SignError::BadSigner)?;
    let signature = STANDARD
        .decode(value)
        .map_err(|_| SignError::BadSignatureText)?;
    UnparsedPublicKey::new(&ED25519, key)
        .verify(message, &signature)
        .map_err(|_| SignError::Mismatch)
}

pub fn verify_table(table: &toml::Table, signature: &SignatureDecl) -> Result<(), SignError> {
    verify_bytes(
        &signature.signer,
        &signature.value,
        &canonical_signed_bytes(table),
    )
}

pub fn generate_key() -> Result<Vec<u8>, SignError> {
    Ed25519KeyPair::generate_pkcs8(&SystemRandom::new())
        .map(|doc| doc.as_ref().to_vec())
        .map_err(|e| SignError::Keygen(e.to_string()))
}

fn key_pair(pkcs8: &[u8]) -> Result<Ed25519KeyPair, SignError> {
    Ed25519KeyPair::from_pkcs8(pkcs8).map_err(|_| SignError::BadKeyFile)
}

pub fn signer_of(pkcs8: &[u8]) -> Result<String, SignError> {
    Ok(public_key_text(key_pair(pkcs8)?.public_key().as_ref()))
}

pub fn sign_table(pkcs8: &[u8], table: &toml::Table) -> Result<SignatureDecl, SignError> {
    let pair = key_pair(pkcs8)?;
    let signature = pair.sign(&canonical_signed_bytes(table));
    Ok(SignatureDecl {
        signer: public_key_text(pair.public_key().as_ref()),
        value: STANDARD.encode(signature.as_ref()),
    })
}

pub fn encode_key_file(pkcs8: &[u8]) -> String {
    format!("{}\n", STANDARD.encode(pkcs8))
}

pub fn decode_key_file(text: &str) -> Result<Vec<u8>, SignError> {
    let pkcs8 = STANDARD
        .decode(text.trim())
        .map_err(|_| SignError::BadKeyFile)?;
    key_pair(&pkcs8)?;
    Ok(pkcs8)
}
