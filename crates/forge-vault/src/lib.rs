mod file;

use std::fmt;
use std::io;
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use ring::aead::{AES_256_GCM, Aad, LessSafeKey, NONCE_LEN, Nonce, UnboundKey};
use ring::rand::{SecureRandom, SystemRandom};
use zeroize::{Zeroize, Zeroizing};

use file::{Rename, Sealed};

pub const MAX_ENTRIES: usize = 500;
pub const MAX_VALUE_BYTES: usize = 16 * 1024;
pub const MAX_CONSUMERS: usize = 32;
pub const KEY_FILE: &str = "key";
pub const DATA_FILE: &str = "vault.json";
pub const CONSUMER_KINDS: [&str; 4] = ["mcp", "engine", "plugin", "remote"];

const KEY_LEN: usize = 32;
const AAD_PREFIX: &[u8] = b"forge-vault/v1\0";
const CHECK_AAD: &[u8] = b"forge-vault/v1\0check";

#[derive(Debug, thiserror::Error)]
pub enum VaultError {
    #[error("the Vault could not use {path}: {source}")]
    Io { path: PathBuf, source: io::Error },
    #[error(
        "the Vault file {path} is damaged ({what}); restore it from a backup, nothing was reset"
    )]
    Corrupt { path: PathBuf, what: String },
    #[error("the Vault file {path} was written by a newer Forge; update Forge to read it")]
    UnknownFormat { path: PathBuf },
    #[error(
        "the Vault key {path} is missing and the Vault holds {entries} secrets; put the key file back, nothing was reset"
    )]
    MissingKey { path: PathBuf, entries: usize },
    #[error("the Vault key {path} is damaged; put the original key file back")]
    KeyCorrupt { path: PathBuf },
    #[error("the Vault key in {dir} does not open this Vault; put the matching key file back")]
    WrongKey { dir: PathBuf },
    #[error("no secret named {name} is in the Vault")]
    NotFound { name: String },
    #[error("a secret named {name} is already in the Vault; replace it instead")]
    NameTaken { name: String },
    #[error(
        "a secret name is 1 to 64 characters of a-z, 0-9, '.', '_' or '-', starting with a letter or digit"
    )]
    BadName,
    #[error(
        "a secret kind is 1 to 32 characters of a-z, 0-9, '.', '_' or '-', starting with a letter or digit"
    )]
    BadKind,
    #[error(
        "a consumer is mcp:<name>, engine:<id>, plugin:<id>, workflow:<project>/<slug> or remote:tls, at most {MAX_CONSUMERS} of them"
    )]
    BadConsumer,
    #[error("the Vault holds at most {MAX_ENTRIES} secrets; remove one first")]
    Full,
    #[error("a secret is at most {MAX_VALUE_BYTES} bytes")]
    ValueTooLarge,
    #[error("a secret cannot be empty")]
    EmptyValue,
    #[error("{consumer} may not use the secret {name}; add it under \"may be used by\" first")]
    NotAConsumer { name: String, consumer: String },
    #[error("the secret {name} did not decrypt; the Vault file or key was changed outside Forge")]
    Undecryptable { name: String },
    #[error("the system random source failed; try again")]
    Random,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VaultRow {
    pub name: String,
    pub kind: String,
    pub consumers: Vec<String>,
    pub created_ms: i64,
    pub updated_ms: i64,
    pub last_used_ms: Option<i64>,
}

pub struct Secret(Zeroizing<String>);

impl Secret {
    pub fn expose(&self) -> &str {
        &self.0
    }
}

impl fmt::Debug for Secret {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("Secret(…)")
    }
}

#[derive(Clone)]
pub(crate) struct Entry {
    pub(crate) name: String,
    pub(crate) kind: String,
    pub(crate) consumers: Vec<String>,
    pub(crate) sealed: Sealed,
    pub(crate) created_ms: i64,
    pub(crate) updated_ms: i64,
    pub(crate) last_used_ms: Option<i64>,
}

pub struct Vault {
    dir: PathBuf,
    key: Option<LessSafeKey>,
    check: Option<Sealed>,
    entries: Vec<Entry>,
    rng: SystemRandom,
    rename: Rename,
}

impl fmt::Debug for Vault {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Vault")
            .field("dir", &self.dir)
            .field("entries", &self.entries.len())
            .field("key_loaded", &self.key.is_some())
            .finish()
    }
}

pub(crate) fn word_ok(s: &str, max: usize) -> bool {
    let b = s.as_bytes();
    b.len() <= max
        && b.first()
            .is_some_and(|c| c.is_ascii_lowercase() || c.is_ascii_digit())
        && b.iter().all(|c| {
            c.is_ascii_lowercase() || c.is_ascii_digit() || matches!(c, b'.' | b'_' | b'-')
        })
}

pub(crate) fn consumer_ok(s: &str) -> bool {
    match s.split_once(':') {
        Some(("workflow", id)) => id.split_once('/').is_some_and(|(project, slug)| {
            !project.is_empty()
                && project.len() <= 19
                && project.bytes().all(|b| b.is_ascii_digit())
                && word_ok(slug, 64)
        }),
        Some((kind, id)) => CONSUMER_KINDS.contains(&kind) && word_ok(id, 64),
        None => false,
    }
}

fn aad(name: &str, kind: &str) -> Vec<u8> {
    let mut aad = Vec::with_capacity(AAD_PREFIX.len() + name.len() + 1 + kind.len());
    aad.extend_from_slice(AAD_PREFIX);
    aad.extend_from_slice(name.as_bytes());
    aad.push(0);
    aad.extend_from_slice(kind.as_bytes());
    aad
}

fn now_ms() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| i64::try_from(d.as_millis()).unwrap_or(i64::MAX))
        .unwrap_or(0)
}

fn seal(
    rng: &SystemRandom,
    key: &LessSafeKey,
    aad: &[u8],
    plain: &[u8],
) -> Result<Sealed, VaultError> {
    let mut nonce = [0u8; NONCE_LEN];
    rng.fill(&mut nonce).map_err(|_| VaultError::Random)?;
    let mut buf = Zeroizing::new(Vec::with_capacity(plain.len() + AES_256_GCM.tag_len()));
    buf.extend_from_slice(plain);
    key.seal_in_place_append_tag(
        Nonce::assume_unique_for_key(nonce),
        Aad::from(aad),
        &mut *buf,
    )
    .map_err(|_| VaultError::ValueTooLarge)?;
    Ok(Sealed {
        nonce,
        bytes: std::mem::take(&mut *buf),
    })
}

fn unseal(key: &LessSafeKey, aad: &[u8], sealed: &Sealed) -> Option<Zeroizing<Vec<u8>>> {
    let mut buf = Zeroizing::new(sealed.bytes.clone());
    let len = key
        .open_in_place(
            Nonce::assume_unique_for_key(sealed.nonce),
            Aad::from(aad),
            buf.as_mut_slice(),
        )
        .ok()?
        .len();
    buf.truncate(len);
    Some(buf)
}

fn check_consumers(consumers: &[String]) -> Result<Vec<String>, VaultError> {
    if consumers.len() > MAX_CONSUMERS || !consumers.iter().all(|c| consumer_ok(c)) {
        return Err(VaultError::BadConsumer);
    }
    let mut list = consumers.to_vec();
    list.sort();
    list.dedup();
    Ok(list)
}

fn check_value(value: &str) -> Result<(), VaultError> {
    if value.is_empty() {
        return Err(VaultError::EmptyValue);
    }
    if value.len() > MAX_VALUE_BYTES {
        return Err(VaultError::ValueTooLarge);
    }
    Ok(())
}

impl Vault {
    pub fn open(dir: &Path) -> Result<Self, VaultError> {
        let key_path = dir.join(KEY_FILE);
        let key = match file::read_capped(&key_path, 64)? {
            None => None,
            Some(bytes) if bytes.len() == KEY_LEN => Some(
                UnboundKey::new(&AES_256_GCM, &bytes)
                    .map(LessSafeKey::new)
                    .map_err(|_| VaultError::KeyCorrupt {
                        path: key_path.clone(),
                    })?,
            ),
            Some(_) => return Err(VaultError::KeyCorrupt { path: key_path }),
        };
        let mut vault = Self {
            dir: dir.to_path_buf(),
            key,
            check: None,
            entries: Vec::new(),
            rng: SystemRandom::new(),
            rename: file::os_rename,
        };
        let data_path = dir.join(DATA_FILE);
        let Some(bytes) = file::read_capped(&data_path, file::MAX_FILE_BYTES)? else {
            return Ok(vault);
        };
        let (check, entries) = file::decode(&data_path, &bytes)?;
        match &vault.key {
            Some(key) => {
                unseal(key, CHECK_AAD, &check).ok_or_else(|| VaultError::WrongKey {
                    dir: dir.to_path_buf(),
                })?;
                vault.check = Some(check);
            }
            None if !entries.is_empty() => {
                return Err(VaultError::MissingKey {
                    path: key_path,
                    entries: entries.len(),
                });
            }
            None => {}
        }
        vault.entries = entries;
        Ok(vault)
    }

    pub fn dir(&self) -> &Path {
        &self.dir
    }

    pub fn list(&self) -> Vec<VaultRow> {
        self.entries
            .iter()
            .map(|e| VaultRow {
                name: e.name.clone(),
                kind: e.kind.clone(),
                consumers: e.consumers.clone(),
                created_ms: e.created_ms,
                updated_ms: e.updated_ms,
                last_used_ms: e.last_used_ms,
            })
            .collect()
    }

    pub fn put(
        &mut self,
        name: &str,
        kind: &str,
        value: &str,
        consumers: &[String],
    ) -> Result<(), VaultError> {
        if !word_ok(name, 64) {
            return Err(VaultError::BadName);
        }
        if !word_ok(kind, 32) {
            return Err(VaultError::BadKind);
        }
        let consumers = check_consumers(consumers)?;
        check_value(value)?;
        if self.position(name).is_ok() {
            return Err(VaultError::NameTaken {
                name: name.to_string(),
            });
        }
        if self.entries.len() >= MAX_ENTRIES {
            return Err(VaultError::Full);
        }
        self.ensure_key()?;
        let sealed = seal(
            &self.rng,
            self.loaded_key()?,
            &aad(name, kind),
            value.as_bytes(),
        )?;
        let now = now_ms();
        let mut entries = self.entries.clone();
        entries.push(Entry {
            name: name.to_string(),
            kind: kind.to_string(),
            consumers,
            sealed,
            created_ms: now,
            updated_ms: now,
            last_used_ms: None,
        });
        entries.sort_by(|a, b| a.name.cmp(&b.name));
        self.commit(entries)
    }

    pub fn replace(&mut self, name: &str, value: &str) -> Result<(), VaultError> {
        check_value(value)?;
        let at = self.position(name)?;
        let mut entries = self.entries.clone();
        let entry = &mut entries[at];
        entry.sealed = seal(
            &self.rng,
            self.loaded_key()?,
            &aad(&entry.name, &entry.kind),
            value.as_bytes(),
        )?;
        entry.updated_ms = now_ms();
        self.commit(entries)
    }

    pub fn set_consumers(&mut self, name: &str, consumers: &[String]) -> Result<(), VaultError> {
        let consumers = check_consumers(consumers)?;
        let at = self.position(name)?;
        let mut entries = self.entries.clone();
        entries[at].consumers = consumers;
        entries[at].updated_ms = now_ms();
        self.commit(entries)
    }

    pub fn remove(&mut self, name: &str) -> Result<(), VaultError> {
        let at = self.position(name)?;
        let mut entries = self.entries.clone();
        entries.remove(at);
        self.commit(entries)
    }

    pub fn reveal(&self, name: &str, consumer: &str) -> Result<Secret, VaultError> {
        let entry = &self.entries[self.position(name)?];
        if !entry.consumers.iter().any(|c| c == consumer) {
            return Err(VaultError::NotAConsumer {
                name: entry.name.clone(),
                consumer: consumer.to_string(),
            });
        }
        let undecryptable = || VaultError::Undecryptable {
            name: entry.name.clone(),
        };
        let mut plain = unseal(
            self.loaded_key()?,
            &aad(&entry.name, &entry.kind),
            &entry.sealed,
        )
        .ok_or_else(undecryptable)?;
        match String::from_utf8(std::mem::take(&mut *plain)) {
            Ok(text) => Ok(Secret(Zeroizing::new(text))),
            Err(e) => {
                e.into_bytes().zeroize();
                Err(undecryptable())
            }
        }
    }

    pub fn touch_used(&mut self, name: &str) -> Result<(), VaultError> {
        let at = self.position(name)?;
        let mut entries = self.entries.clone();
        entries[at].last_used_ms = Some(now_ms());
        self.commit(entries)
    }

    fn position(&self, name: &str) -> Result<usize, VaultError> {
        self.entries
            .binary_search_by(|e| e.name.as_str().cmp(name))
            .map_err(|_| VaultError::NotFound {
                name: name.to_string(),
            })
    }

    fn loaded_key(&self) -> Result<&LessSafeKey, VaultError> {
        self.key.as_ref().ok_or_else(|| VaultError::MissingKey {
            path: self.dir.join(KEY_FILE),
            entries: self.entries.len(),
        })
    }

    fn ensure_key(&mut self) -> Result<(), VaultError> {
        if self.key.is_some() {
            return Ok(());
        }
        let key_path = self.dir.join(KEY_FILE);
        if key_path.exists() {
            return Err(VaultError::Io {
                path: key_path,
                source: io::Error::from(io::ErrorKind::AlreadyExists),
            });
        }
        let mut bytes = Zeroizing::new([0u8; KEY_LEN]);
        self.rng
            .fill(bytes.as_mut_slice())
            .map_err(|_| VaultError::Random)?;
        let key = UnboundKey::new(&AES_256_GCM, bytes.as_slice())
            .map(LessSafeKey::new)
            .map_err(|_| VaultError::Random)?;
        file::create_dir(&self.dir)?;
        file::write_atomic(&self.dir, KEY_FILE, bytes.as_slice(), self.rename)?;
        self.key = Some(key);
        self.check = None;
        Ok(())
    }

    fn commit(&mut self, entries: Vec<Entry>) -> Result<(), VaultError> {
        self.ensure_key()?;
        let check = match &self.check {
            Some(check) => check.clone(),
            None => seal(&self.rng, self.loaded_key()?, CHECK_AAD, b"")?,
        };
        let path = self.dir.join(DATA_FILE);
        let bytes = file::encode(&path, &check, &entries)?;
        file::write_atomic(&self.dir, DATA_FILE, &bytes, self.rename)?;
        self.check = Some(check);
        self.entries = entries;
        Ok(())
    }
}
