use std::collections::BTreeMap;
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant, UNIX_EPOCH};

use forge_paths::DataDir;
use forge_paths::install_map::{InstallMap, InstalledBy, NewInstall};
use forge_paths::os::available_space;
use futures_util::StreamExt;
use reqwest::StatusCode;
use reqwest::header::{CONTENT_RANGE, RANGE};
use ring::digest;

use crate::{
    CONNECT_TIMEOUT, IDLE_TIMEOUT, InstallError, InstallSource, hex_lower, paths_error,
    remove_if_exists, safe_relative, validate_dest,
};

const MANIFEST: &str = "pack.txt";

const IN_USE: Duration = Duration::from_secs(3);

const DAMAGED: &str = "The file arrived damaged. Press Download to get it again.";
const CUT_OFF: &str = "The download was cut off. Press Download to continue.";
const UNREACHABLE: &str =
    "Could not reach the download server. Check the internet connection, then press Download.";

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PackFile {
    pub path: String,
    pub url: String,
    pub size: u64,
    pub sha256: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Pack {
    pub name: String,
    pub version: String,
    pub files: Vec<PackFile>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct FileState {
    pub have: u64,
    pub ready: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct Entry {
    sha256: String,
    modified: u128,
    wrote: bool,
}

type Manifest = BTreeMap<String, Entry>;

fn manifest_read(dir: &Path) -> Manifest {
    let Ok(text) = std::fs::read_to_string(dir.join(MANIFEST)) else {
        return Manifest::new();
    };
    text.lines()
        .filter_map(|line| {
            let mut fields = line.split('\t');
            let path = fields.next()?.to_owned();
            let entry = Entry {
                sha256: fields.next()?.to_owned(),
                modified: fields.next()?.parse().ok()?,
                wrote: fields.next()? == "1",
            };
            Some((path, entry))
        })
        .collect()
}

fn manifest_write(dir: &Path, manifest: &Manifest) -> Result<(), InstallError> {
    let text: String = manifest
        .iter()
        .map(|(path, e)| {
            format!(
                "{path}\t{}\t{}\t{}\n",
                e.sha256,
                e.modified,
                u8::from(e.wrote)
            )
        })
        .collect();
    let tmp = dir.join(format!("{MANIFEST}.tmp"));
    let path = dir.join(MANIFEST);
    std::fs::write(&tmp, text).map_err(|err| InstallError::io(&tmp, &err))?;
    std::fs::rename(&tmp, &path).map_err(|err| InstallError::io(&path, &err))
}

fn modified(meta: &std::fs::Metadata) -> u128 {
    meta.modified()
        .ok()
        .and_then(|at| at.duration_since(UNIX_EPOCH).ok())
        .map_or(0, |since| since.as_nanos())
}

fn len_of(path: &Path) -> Option<u64> {
    std::fs::metadata(path)
        .ok()
        .filter(std::fs::Metadata::is_file)
        .map(|meta| meta.len())
}

fn part_of(path: &Path) -> PathBuf {
    let mut name = path.as_os_str().to_owned();
    name.push(".part");
    PathBuf::from(name)
}

fn verified(path: &Path, file: &PackFile, manifest: &Manifest) -> bool {
    let Some(entry) = manifest.get(&file.path) else {
        return false;
    };
    std::fs::metadata(path).is_ok_and(|meta| {
        meta.is_file()
            && meta.len() == file.size
            && entry.sha256 == file.sha256
            && entry.modified == modified(&meta)
    })
}

pub fn pack_state(dir: &Path, pack: &Pack) -> Vec<FileState> {
    let manifest = manifest_read(dir);
    pack.files
        .iter()
        .map(|file| {
            let path = dir.join(&file.path);
            let ready = verified(&path, file, &manifest);
            let have = len_of(&path)
                .or_else(|| len_of(&part_of(&path)))
                .map_or(0, |len| len.min(file.size));
            FileState { have, ready }
        })
        .collect()
}

fn local(dir: &Path, file: &PackFile) -> Result<PathBuf, InstallError> {
    Ok(dir.join(safe_relative(&file.path)?))
}

pub fn pack_preflight(dir: &Path, pack: &Pack, c_confirmed: bool) -> Result<(), InstallError> {
    for file in &pack.files {
        InstallSource::new(file.url.as_str())?;
        local(dir, file)?;
        if file.size == 0
            || file.sha256.len() != 64
            || !file.sha256.bytes().all(|b| b.is_ascii_hexdigit())
        {
            return Err(InstallError::Refused(format!(
                "{} is not pinned by size and SHA-256",
                file.path
            )));
        }
    }
    validate_dest(dir, c_confirmed).map_err(|_| {
        InstallError::Refused(format!(
            "{} cannot hold the voice files. Choose another folder.",
            dir.display()
        ))
    })?;
    let needed: u64 = pack
        .files
        .iter()
        .zip(pack_state(dir, pack))
        .map(|(file, state)| file.size - state.have)
        .sum();
    let nearest = dir.ancestors().find(|at| at.is_dir()).unwrap_or(dir);
    let free = available_space(nearest).map_err(|err| {
        InstallError::Refused(format!(
            "could not check the free space for {}: {err}",
            dir.display()
        ))
    })?;
    if free < needed {
        return Err(InstallError::Refused(format!(
            "Not enough free space in {}: {} MB are needed and {} MB are free. Free some space or choose another folder.",
            dir.display(),
            needed.div_ceil(1_000_000),
            free / 1_000_000
        )));
    }
    Ok(())
}

fn loopback(url: &reqwest::Url) -> bool {
    url.host_str()
        .is_some_and(|host| ["localhost", "127.0.0.1", "::1", "[::1]"].contains(&host))
}

fn client() -> Result<reqwest::Client, InstallError> {
    let redirects = reqwest::redirect::Policy::custom(|attempt| {
        let from_test_server = attempt
            .previous()
            .first()
            .is_some_and(|first| first.scheme() == "http" && loopback(first));
        let to = attempt.url();
        if attempt.previous().len() > 10 {
            attempt.error("too many redirects")
        } else if to.scheme() == "https" || (from_test_server && loopback(to)) {
            attempt.follow()
        } else {
            attempt.error("a redirect left HTTPS")
        }
    });
    reqwest::Client::builder()
        .connect_timeout(CONNECT_TIMEOUT)
        .read_timeout(IDLE_TIMEOUT)
        .redirect(redirects)
        .build()
        .map_err(|err| {
            InstallError::Backend(format!("HTTP client could not be constructed: {err}"))
        })
}

async fn request(
    client: &reqwest::Client,
    url: &str,
    from: u64,
) -> Result<reqwest::Response, InstallError> {
    let mut request = client.get(url);
    if from > 0 {
        request = request.header(RANGE, format!("bytes={from}-"));
    }
    request.send().await.map_err(|err| {
        InstallError::Refused(if err.is_redirect() {
            "The download server sent Forge to an address that is not secure. Try again later."
                .to_owned()
        } else {
            UNREACHABLE.to_owned()
        })
    })
}

fn continues(response: &reqwest::Response, from: u64, size: u64) -> bool {
    response.status() == StatusCode::PARTIAL_CONTENT
        && response
            .headers()
            .get(CONTENT_RANGE)
            .and_then(|value| value.to_str().ok())
            .is_some_and(|range| {
                range.starts_with(&format!("bytes {from}-")) && range.ends_with(&format!("/{size}"))
            })
}

async fn fetch(client: &reqwest::Client, file: &PackFile, part: &Path) -> Result<(), InstallError> {
    let mut have = len_of(part).unwrap_or(0);
    if have > file.size {
        have = 0;
    }
    if have == file.size {
        return Ok(());
    }
    let mut response = request(client, &file.url, have).await?;
    if have > 0 && !continues(&response, have, file.size) {
        have = 0;
        if response.status() != StatusCode::OK {
            response = request(client, &file.url, 0).await?;
        }
    }
    if !response.status().is_success() {
        return Err(InstallError::Refused(format!(
            "The download server answered {}. Try again later.",
            response.status().as_u16()
        )));
    }
    let mut out = std::fs::OpenOptions::new()
        .create(true)
        .write(true)
        .append(have > 0)
        .truncate(have == 0)
        .open(part)
        .map_err(|err| InstallError::io(part, &err))?;
    let mut stream = response.bytes_stream();
    while let Some(chunk) = stream.next().await {
        let chunk = chunk.map_err(|_| InstallError::Refused(CUT_OFF.to_owned()))?;
        have = have.saturating_add(chunk.len() as u64);
        if have > file.size {
            drop(out);
            remove_if_exists(part)?;
            return Err(InstallError::Refused(DAMAGED.to_owned()));
        }
        out.write_all(&chunk)
            .map_err(|err| InstallError::io(part, &err))?;
    }
    out.sync_all().map_err(|err| InstallError::io(part, &err))?;
    if have < file.size {
        return Err(InstallError::Refused(CUT_OFF.to_owned()));
    }
    Ok(())
}

async fn matches(path: &Path, file: &PackFile) -> Result<bool, InstallError> {
    if len_of(path) != Some(file.size) {
        return Ok(false);
    }
    let at = path.to_path_buf();
    let hashed = tokio::task::spawn_blocking(move || -> std::io::Result<String> {
        let mut source = std::fs::File::open(at)?;
        let mut hash = digest::Context::new(&digest::SHA256);
        let mut buf = vec![0_u8; 1 << 16];
        loop {
            match source.read(&mut buf)? {
                0 => return Ok(hex_lower(hash.finish().as_ref())),
                n => hash.update(&buf[..n]),
            }
        }
    })
    .await
    .map_err(|err| InstallError::Backend(err.to_string()))?
    .map_err(|err| InstallError::io(path, &err))?;
    Ok(hashed == file.sha256)
}

pub async fn download_pack(
    data: &DataDir,
    dir: &Path,
    pack: &Pack,
    c_confirmed: bool,
) -> Result<(), InstallError> {
    pack_preflight(dir, pack, c_confirmed)?;
    std::fs::create_dir_all(dir).map_err(|err| InstallError::io(dir, &err))?;
    record(data, dir, pack)?;
    let client = client()?;
    let mut manifest = manifest_read(dir);
    for file in &pack.files {
        let path = local(dir, file)?;
        if verified(&path, file, &manifest) {
            continue;
        }
        let part = part_of(&path);
        let ours = manifest.get(&file.path).is_some_and(|e| e.wrote);
        let stale = manifest
            .get(&file.path)
            .is_some_and(|e| e.sha256 != file.sha256);
        let mut wrote = ours;
        if path.exists() && !matches(&path, file).await? {
            if !ours {
                return Err(InstallError::Refused(format!(
                    "{} is already there and is not part of the voice files. Move it away, or choose another folder.",
                    path.display()
                )));
            }
            remove_if_exists(&path)?;
        }
        if !path.exists() {
            if stale {
                remove_if_exists(&part)?;
            }
            wrote = true;
            let parent = path.parent().unwrap_or(dir);
            std::fs::create_dir_all(parent).map_err(|err| InstallError::io(parent, &err))?;
            manifest.insert(
                file.path.clone(),
                Entry {
                    sha256: file.sha256.clone(),
                    modified: 0,
                    wrote,
                },
            );
            manifest_write(dir, &manifest)?;
            fetch(&client, file, &part).await?;
            if !matches(&part, file).await? {
                remove_if_exists(&part)?;
                return Err(InstallError::Refused(DAMAGED.to_owned()));
            }
            std::fs::rename(&part, &path).map_err(|err| InstallError::io(&path, &err))?;
        }
        let meta = std::fs::metadata(&path).map_err(|err| InstallError::io(&path, &err))?;
        manifest.insert(
            file.path.clone(),
            Entry {
                sha256: file.sha256.clone(),
                modified: modified(&meta),
                wrote,
            },
        );
        manifest_write(dir, &manifest)?;
    }
    record(data, dir, pack)
}

fn record(data: &DataDir, dir: &Path, pack: &Pack) -> Result<(), InstallError> {
    InstallMap::open(data)
        .map_err(paths_error)?
        .record(NewInstall {
            name: pack.name.clone(),
            version: Some(pack.version.clone()),
            path: dir.to_path_buf(),
            installed_by: InstalledBy::User,
            project_root: None,
            user_chosen_location: true,
        })
        .map(|_| ())
        .map_err(paths_error)
}

fn remove_when_free(path: &Path) -> Result<(), InstallError> {
    let last = Instant::now() + IN_USE;
    loop {
        match remove_if_exists(path) {
            Err(_) if Instant::now() < last => std::thread::sleep(Duration::from_millis(50)),
            result => return result,
        }
    }
}

pub fn remove_pack(data: &DataDir, dir: &Path, pack: &Pack) -> Result<(), InstallError> {
    let manifest = manifest_read(dir);
    for file in &pack.files {
        if !manifest.get(&file.path).is_some_and(|e| e.wrote) {
            continue;
        }
        let path = local(dir, file)?;
        for at in [part_of(&path), path.clone()] {
            remove_when_free(&at).map_err(|_| {
                InstallError::Refused(format!(
                    "{} could not be deleted. End the conversation, then press Remove again.",
                    at.display()
                ))
            })?;
        }
    }
    remove_if_exists(&dir.join(MANIFEST))?;
    for file in &pack.files {
        let path = local(dir, file)?;
        for folder in path.ancestors().skip(1).take_while(|at| *at != dir) {
            let _ = std::fs::remove_dir(folder);
        }
    }
    InstallMap::open(data)
        .map_err(paths_error)?
        .forget(&pack.name, dir)
        .map(|_| ())
        .map_err(paths_error)
}
