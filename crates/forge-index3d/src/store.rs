use std::collections::HashSet;
use std::fs::{File, OpenOptions};
use std::io::{BufWriter, Write};
use std::path::{Path, PathBuf};

use forge_paths::project::ProjectDirs;
use serde::{Deserialize, Serialize};

use crate::graph::FileRec;

pub const FORMAT_VERSION: u32 = 1;
pub const EXTRACTOR: &str = "x5 rust-0.24.2 ts-0.23.2 js-0.25.0 py-0.25.0 outline-1";
pub const FILE_NAME: &str = "index3d.v1.jsonl";
pub const TMP_NAME: &str = "index3d.v1.jsonl.tmp";
pub const MAX_SNAPSHOT_BYTES: u64 = 256 << 20;

pub fn oversize_reason(bytes: u64) -> String {
    format!(
        "snapshot is {} MiB, over the {} MiB limit; it will be rebuilt",
        bytes >> 20,
        MAX_SNAPSHOT_BYTES >> 20
    )
}

#[derive(Debug, thiserror::Error)]
pub enum StoreError {
    #[error("{path}: {source}")]
    Io {
        path: PathBuf,
        source: std::io::Error,
    },
    #[error("snapshot is not valid: {0}")]
    Invalid(String),
    #[error("cannot open the project folder: {0}")]
    Project(String),
}

fn io(path: &Path) -> impl FnOnce(std::io::Error) -> StoreError + '_ {
    move |source| StoreError::Io {
        path: path.to_path_buf(),
        source,
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Header {
    pub v: u32,
    pub ext: String,
    pub weights: String,
    pub files: u32,
    pub nodes: u32,
}

#[derive(Debug)]
pub enum Loaded {
    Missing,
    Invalid(String),
    Records {
        files: Vec<FileRec>,
        torn: bool,
        header: Header,
    },
}

#[derive(Debug)]
pub struct Store {
    dir: PathBuf,
    path: PathBuf,
    known: HashSet<String>,
    live: usize,
    dead: usize,
    lead_newline: bool,
}

#[derive(Serialize, Deserialize)]
struct Tombstone {
    del: String,
}

impl Store {
    pub fn open(root: &Path) -> Result<Store, StoreError> {
        Store::open_in(root, None)
    }

    pub fn open_in(root: &Path, override_dir: Option<&Path>) -> Result<Store, StoreError> {
        let dir = match override_dir {
            Some(dir) => {
                std::fs::create_dir_all(dir).map_err(io(dir))?;
                dir.to_path_buf()
            }
            None => {
                let project =
                    ProjectDirs::open(root).map_err(|e| StoreError::Project(e.to_string()))?;
                let forge = project.forge_dir();
                let dir = project.index();
                std::fs::create_dir_all(&dir).map_err(io(&dir))?;
                let ignore = forge.join(".gitignore");
                if !ignore.exists() {
                    std::fs::write(&ignore, "*\n").map_err(io(&ignore))?;
                }
                dir
            }
        };
        Ok(Store {
            path: dir.join(FILE_NAME),
            dir,
            known: HashSet::new(),
            live: 0,
            dead: 0,
            lead_newline: false,
        })
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    pub fn disk_bytes(&self) -> u64 {
        std::fs::metadata(&self.path).map(|m| m.len()).unwrap_or(0)
    }

    pub fn read_header_in(root: &Path, override_dir: Option<&Path>) -> Option<Header> {
        let path = match override_dir {
            Some(dir) => dir.join(FILE_NAME),
            None => ProjectDirs::open(root).ok()?.index().join(FILE_NAME),
        };
        let file = File::open(path).ok()?;
        let mut line = String::new();
        std::io::BufRead::read_line(&mut std::io::BufReader::new(file), &mut line).ok()?;
        let header: Header = serde_json::from_str(line.trim()).ok()?;
        (header.v == FORMAT_VERSION && header.ext == EXTRACTOR).then_some(header)
    }

    pub fn load(&mut self, workers: usize) -> Result<Loaded, StoreError> {
        let _ = std::fs::remove_file(self.dir.join(TMP_NAME));
        match std::fs::metadata(&self.path) {
            Ok(meta) if meta.len() > MAX_SNAPSHOT_BYTES => {
                return Ok(Loaded::Invalid(oversize_reason(meta.len())));
            }
            Ok(_) => {}
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(Loaded::Missing),
            Err(e) => return Err(io(&self.path)(e)),
        }
        let bytes = match std::fs::read(&self.path) {
            Ok(b) => b,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(Loaded::Missing),
            Err(e) => return Err(io(&self.path)(e)),
        };
        let mut raw = bytes.split(|b| *b == b'\n');
        let Some(first) = raw.next() else {
            return Ok(Loaded::Invalid("empty snapshot".into()));
        };
        let first = String::from_utf8_lossy(first);
        let header: Header = match serde_json::from_str(&first) {
            Ok(h) => h,
            Err(e) => return Ok(Loaded::Invalid(format!("unreadable header: {e}"))),
        };
        if header.v != FORMAT_VERSION {
            return Ok(Loaded::Invalid(format!(
                "format version {} (expected {FORMAT_VERSION})",
                header.v
            )));
        }
        if header.ext != EXTRACTOR {
            return Ok(Loaded::Invalid(
                "written by other grammar versions".to_string(),
            ));
        }
        let rest_bytes: Vec<&[u8]> = raw.collect();
        let tail_len = rest_bytes.last().map_or(0, |l| l.len());
        let rest: Vec<std::borrow::Cow<'_, str>> = rest_bytes
            .iter()
            .map(|l| String::from_utf8_lossy(l))
            .collect();
        let (complete, tail): (Vec<&str>, &str) = match rest.split_last() {
            Some((last, body)) => (body.iter().map(|c| c.as_ref()).collect(), last.as_ref()),
            None => (Vec::new(), ""),
        };
        let complete: &[&str] = &complete;
        let mut torn = false;
        let mut parsed: Vec<Option<Parsed>> = parse_lines(complete, workers);
        if parsed.len() != complete.len() {
            return Ok(Loaded::Invalid("snapshot could not be read".into()));
        }
        let corrupt = complete
            .iter()
            .zip(parsed.iter())
            .filter(|(l, p)| !l.trim().is_empty() && p.is_none())
            .count();
        if corrupt > 0 {
            return Ok(Loaded::Invalid("a record in the middle is corrupt".into()));
        }
        let mut tail_rec = None;
        if !tail.trim().is_empty() {
            match parse_line(tail) {
                Some(p) => tail_rec = Some(p),
                None => torn = true,
            }
        }
        parsed.push(tail_rec);
        let mut map: std::collections::HashMap<String, FileRec> = std::collections::HashMap::new();
        let mut dead = 0usize;
        for p in parsed {
            match p {
                Some(Parsed::Rec(rec)) => {
                    if map.insert(rec.path.clone(), *rec).is_some() {
                        dead += 1;
                    }
                }
                Some(Parsed::Del(path)) => {
                    if map.remove(&path).is_some() {
                        dead += 1;
                    }
                    dead += 1;
                }
                None => {}
            }
        }
        if torn {
            let keep = bytes.len() - tail_len;
            let file = OpenOptions::new()
                .write(true)
                .open(&self.path)
                .map_err(io(&self.path))?;
            file.set_len(keep as u64).map_err(io(&self.path))?;
        }
        self.lead_newline = !torn && !bytes.ends_with(b"\n");
        self.known = map.keys().cloned().collect();
        self.live = map.len();
        self.dead = dead;
        let files: Vec<FileRec> = map.into_values().collect();
        Ok(Loaded::Records {
            files,
            torn,
            header,
        })
    }

    pub fn write_all(
        &mut self,
        files: &[FileRec],
        nodes: usize,
        weights: &str,
    ) -> Result<(), StoreError> {
        let tmp = self.dir.join(TMP_NAME);
        {
            let file = File::create(&tmp).map_err(io(&tmp))?;
            let mut w = BufWriter::with_capacity(1 << 20, file);
            let header = Header {
                v: FORMAT_VERSION,
                ext: EXTRACTOR.to_string(),
                weights: weights.to_string(),
                files: files.len() as u32,
                nodes: nodes as u32,
            };
            serde_json::to_writer(&mut w, &header)
                .map_err(|e| StoreError::Invalid(e.to_string()))?;
            w.write_all(b"\n").map_err(io(&tmp))?;
            for rec in files {
                serde_json::to_writer(&mut w, rec)
                    .map_err(|e| StoreError::Invalid(e.to_string()))?;
                w.write_all(b"\n").map_err(io(&tmp))?;
            }
            w.flush().map_err(io(&tmp))?;
            w.get_ref().sync_all().map_err(io(&tmp))?;
        }
        std::fs::rename(&tmp, &self.path).map_err(io(&self.path))?;
        self.known = files.iter().map(|f| f.path.clone()).collect();
        self.live = files.len();
        self.dead = 0;
        self.lead_newline = false;
        Ok(())
    }

    pub fn append(&mut self, changed: &[&FileRec], deleted: &[&str]) -> Result<(), StoreError> {
        let file = OpenOptions::new()
            .append(true)
            .open(&self.path)
            .map_err(io(&self.path))?;
        let mut w = BufWriter::new(file);
        if self.lead_newline {
            w.write_all(b"\n").map_err(io(&self.path))?;
            self.lead_newline = false;
        }
        for rec in changed {
            serde_json::to_writer(&mut w, rec).map_err(|e| StoreError::Invalid(e.to_string()))?;
            w.write_all(b"\n").map_err(io(&self.path))?;
            if self.known.insert(rec.path.clone()) {
                self.live += 1;
            } else {
                self.dead += 1;
            }
        }
        for path in deleted {
            let t = Tombstone {
                del: (*path).to_string(),
            };
            serde_json::to_writer(&mut w, &t).map_err(|e| StoreError::Invalid(e.to_string()))?;
            w.write_all(b"\n").map_err(io(&self.path))?;
            if self.known.remove(*path) {
                self.live = self.live.saturating_sub(1);
                self.dead += 1;
            }
            self.dead += 1;
        }
        w.flush().map_err(io(&self.path))?;
        Ok(())
    }

    pub fn needs_compaction(&self) -> bool {
        self.dead > self.live.max(16)
    }

    pub fn counts(&self) -> (usize, usize) {
        (self.live, self.dead)
    }
}

enum Parsed {
    Rec(Box<FileRec>),
    Del(String),
}

fn parse_line(line: &str) -> Option<Parsed> {
    let line = line.trim();
    if line.is_empty() {
        return None;
    }
    if line.starts_with("{\"del\"") {
        let t: Tombstone = serde_json::from_str(line).ok()?;
        return Some(Parsed::Del(t.del));
    }
    serde_json::from_str::<FileRec>(line)
        .ok()
        .map(|r| Parsed::Rec(Box::new(r)))
}

fn parse_lines(lines: &[&str], workers: usize) -> Vec<Option<Parsed>> {
    let workers = workers.clamp(1, 8);
    if lines.len() < 64 || workers == 1 {
        return lines.iter().map(|l| parse_line(l)).collect();
    }
    let chunk = lines.len().div_ceil(workers);
    let mut out: Vec<Vec<Option<Parsed>>> = Vec::new();
    std::thread::scope(|s| {
        let handles: Vec<_> = lines
            .chunks(chunk)
            .map(|c| s.spawn(move || c.iter().map(|l| parse_line(l)).collect::<Vec<_>>()))
            .collect();
        for h in handles {
            if let Ok(v) = h.join() {
                out.push(v);
            }
        }
    });
    out.into_iter().flatten().collect()
}
