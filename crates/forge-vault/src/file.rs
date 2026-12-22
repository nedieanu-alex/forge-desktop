use std::fs::{self, File, OpenOptions};
use std::io::{self, ErrorKind, Read, Write};
use std::path::Path;

use base64::Engine as _;
use base64::engine::general_purpose::STANDARD;
use ring::aead::{AES_256_GCM, NONCE_LEN};
use serde::{Deserialize, Serialize};
use zeroize::Zeroizing;

use crate::{Entry, MAX_ENTRIES, MAX_VALUE_BYTES, VaultError, consumer_ok, word_ok};

pub(crate) const FORMAT: &str = "forge-vault/v1";
pub(crate) const MAX_FILE_BYTES: u64 = 16 * 1024 * 1024;

pub(crate) type Rename = fn(&Path, &Path) -> io::Result<()>;

#[derive(Clone)]
pub(crate) struct Sealed {
    pub(crate) nonce: [u8; NONCE_LEN],
    pub(crate) bytes: Vec<u8>,
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct VaultFile {
    format: String,
    check: CheckFile,
    entries: Vec<EntryFile>,
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct CheckFile {
    nonce: String,
    sealed: String,
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct EntryFile {
    name: String,
    kind: String,
    consumers: Vec<String>,
    nonce: String,
    sealed: String,
    created_ms: i64,
    updated_ms: i64,
    last_used_ms: Option<i64>,
}

pub(crate) fn os_rename(from: &Path, to: &Path) -> io::Result<()> {
    fs::rename(from, to)
}

fn io_err(path: &Path, source: io::Error) -> VaultError {
    VaultError::Io {
        path: path.to_path_buf(),
        source,
    }
}

fn sealed_from(nonce: &str, sealed: &str) -> Option<Sealed> {
    let nonce: [u8; NONCE_LEN] = STANDARD.decode(nonce).ok()?.try_into().ok()?;
    let bytes = STANDARD.decode(sealed).ok()?;
    let tag = AES_256_GCM.tag_len();
    (bytes.len() >= tag && bytes.len() <= MAX_VALUE_BYTES + tag).then_some(Sealed { nonce, bytes })
}

pub(crate) fn decode(path: &Path, bytes: &[u8]) -> Result<(Sealed, Vec<Entry>), VaultError> {
    let corrupt = |what: String| VaultError::Corrupt {
        path: path.to_path_buf(),
        what,
    };
    let doc: VaultFile = serde_json::from_slice(bytes).map_err(|e| {
        corrupt(format!(
            "it is not readable at line {} column {}",
            e.line(),
            e.column()
        ))
    })?;
    if doc.format != FORMAT {
        return Err(VaultError::UnknownFormat {
            path: path.to_path_buf(),
        });
    }
    if doc.entries.len() > MAX_ENTRIES {
        return Err(corrupt(format!("it holds more than {MAX_ENTRIES} entries")));
    }
    let check = sealed_from(&doc.check.nonce, &doc.check.sealed)
        .ok_or_else(|| corrupt("its key check is malformed".to_string()))?;
    let mut entries: Vec<Entry> = Vec::with_capacity(doc.entries.len());
    for (at, e) in doc.entries.into_iter().enumerate() {
        let bad = |field: &str| corrupt(format!("entry {} has a bad {field}", at + 1));
        if !word_ok(&e.name, 64) {
            return Err(bad("name"));
        }
        if !word_ok(&e.kind, 32) {
            return Err(bad("kind"));
        }
        if e.consumers.len() > crate::MAX_CONSUMERS || !e.consumers.iter().all(|c| consumer_ok(c)) {
            return Err(bad("consumer list"));
        }
        let sealed = sealed_from(&e.nonce, &e.sealed).ok_or_else(|| bad("sealed value"))?;
        if entries.iter().any(|seen| seen.name == e.name) {
            return Err(bad("name (it is used twice)"));
        }
        entries.push(Entry {
            name: e.name,
            kind: e.kind,
            consumers: e.consumers,
            sealed,
            created_ms: e.created_ms,
            updated_ms: e.updated_ms,
            last_used_ms: e.last_used_ms,
        });
    }
    entries.sort_by(|a, b| a.name.cmp(&b.name));
    Ok((check, entries))
}

pub(crate) fn encode(
    path: &Path,
    check: &Sealed,
    entries: &[Entry],
) -> Result<Vec<u8>, VaultError> {
    let doc = VaultFile {
        format: FORMAT.to_string(),
        check: CheckFile {
            nonce: STANDARD.encode(check.nonce),
            sealed: STANDARD.encode(&check.bytes),
        },
        entries: entries
            .iter()
            .map(|e| EntryFile {
                name: e.name.clone(),
                kind: e.kind.clone(),
                consumers: e.consumers.clone(),
                nonce: STANDARD.encode(e.sealed.nonce),
                sealed: STANDARD.encode(&e.sealed.bytes),
                created_ms: e.created_ms,
                updated_ms: e.updated_ms,
                last_used_ms: e.last_used_ms,
            })
            .collect(),
    };
    serde_json::to_vec_pretty(&doc).map_err(|_| VaultError::Corrupt {
        path: path.to_path_buf(),
        what: "it could not be encoded".to_string(),
    })
}

pub(crate) fn read_capped(path: &Path, cap: u64) -> Result<Option<Zeroizing<Vec<u8>>>, VaultError> {
    let file = match File::open(path) {
        Ok(file) => file,
        Err(e) if e.kind() == ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(io_err(path, e)),
    };
    let len = file.metadata().map_err(|e| io_err(path, e))?.len();
    let room = usize::try_from(len.min(cap) + 1).unwrap_or(usize::MAX);
    let mut bytes = Zeroizing::new(Vec::with_capacity(room));
    file.take(cap + 1)
        .read_to_end(&mut bytes)
        .map_err(|e| io_err(path, e))?;
    if u64::try_from(bytes.len()).unwrap_or(u64::MAX) > cap {
        return Err(VaultError::Corrupt {
            path: path.to_path_buf(),
            what: format!("it is larger than {cap} bytes"),
        });
    }
    Ok(Some(bytes))
}

pub(crate) fn create_dir(dir: &Path) -> Result<(), VaultError> {
    make_dir(dir).map_err(|e| io_err(dir, e))
}

#[cfg(unix)]
fn make_dir(dir: &Path) -> io::Result<()> {
    use std::os::unix::fs::DirBuilderExt;
    fs::DirBuilder::new()
        .recursive(true)
        .mode(0o700)
        .create(dir)
}

#[cfg(not(unix))]
fn make_dir(dir: &Path) -> io::Result<()> {
    fs::create_dir_all(dir)
}

#[cfg(unix)]
fn owner_only(options: &mut OpenOptions) {
    use std::os::unix::fs::OpenOptionsExt;
    options.mode(0o600);
}

#[cfg(not(unix))]
fn owner_only(_options: &mut OpenOptions) {}

#[cfg(unix)]
fn sync_dir(dir: &Path) -> io::Result<()> {
    File::open(dir)?.sync_all()
}

#[cfg(not(unix))]
fn sync_dir(_dir: &Path) -> io::Result<()> {
    Ok(())
}

fn write_new(path: &Path, bytes: &[u8]) -> io::Result<()> {
    let mut options = OpenOptions::new();
    options.write(true).create_new(true);
    owner_only(&mut options);
    let mut file = options.open(path)?;
    file.write_all(bytes)?;
    file.sync_all()
}

pub(crate) fn write_atomic(
    dir: &Path,
    name: &str,
    bytes: &[u8],
    rename: Rename,
) -> Result<(), VaultError> {
    let target = dir.join(name);
    let tmp = dir.join(format!("{name}.tmp"));
    match fs::remove_file(&tmp) {
        Ok(()) => {}
        Err(e) if e.kind() == ErrorKind::NotFound => {}
        Err(e) => return Err(io_err(&tmp, e)),
    }
    if let Err(e) = write_new(&tmp, bytes).and_then(|()| rename(&tmp, &target)) {
        let _ = fs::remove_file(&tmp);
        return Err(io_err(&target, e));
    }
    sync_dir(dir).map_err(|e| io_err(dir, e))
}
