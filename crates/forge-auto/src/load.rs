use std::io::{ErrorKind, Read, Write};
use std::path::{Path, PathBuf};

use forge_core::ipc_workflow::{ProblemRow, WORKFLOWS_PER_PROJECT, WorkflowSlug, YAML_MAX};
use sha2::{Digest, Sha256};

use crate::AutoError;
use crate::model::Workflow;
use crate::validate::{ValidateCtx, validate};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Loaded {
    pub text: String,
    pub hash: String,
    pub result: Result<Workflow, Vec<Problem>>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Problem {
    pub path: String,
    pub why: String,
}

impl Problem {
    pub fn new(path: impl Into<String>, why: impl Into<String>) -> Self {
        Problem {
            path: path.into(),
            why: why.into(),
        }
    }

    pub fn row(&self) -> ProblemRow {
        ProblemRow {
            path: self.path.clone(),
            why: self.why.clone(),
        }
    }
}

pub const EXTENSION: &str = "yaml";

pub fn file_of(dir: &Path, slug: &WorkflowSlug) -> PathBuf {
    dir.join(format!("{slug}.{EXTENSION}"))
}

pub fn read_text(dir: &Path, slug: &WorkflowSlug) -> Result<Option<String>, AutoError> {
    let path = file_of(dir, slug);
    let file = match std::fs::File::open(&path) {
        Ok(file) => file,
        Err(err) if err.kind() == ErrorKind::NotFound => return Ok(None),
        Err(source) => return Err(AutoError::Read { path, source }),
    };
    let mut bytes = Vec::new();
    let limit = u64::try_from(YAML_MAX).unwrap_or(u64::MAX) + 1;
    file.take(limit)
        .read_to_end(&mut bytes)
        .map_err(|source| AutoError::Read {
            path: path.clone(),
            source,
        })?;
    if bytes.len() > YAML_MAX {
        return Err(AutoError::TooLarge {
            path,
            bytes: u64::try_from(bytes.len()).unwrap_or(u64::MAX),
            max: YAML_MAX,
        });
    }
    String::from_utf8(bytes)
        .map(Some)
        .map_err(|_| AutoError::Read {
            path,
            source: std::io::Error::new(ErrorKind::InvalidData, "the file is not UTF-8 text"),
        })
}

pub fn load(dir: &Path, slug: &WorkflowSlug) -> Result<Loaded, AutoError> {
    load_with(dir, slug, None)
}

pub fn load_with(
    dir: &Path,
    slug: &WorkflowSlug,
    ctx: Option<&ValidateCtx>,
) -> Result<Loaded, AutoError> {
    let Some(text) = read_text(dir, slug)? else {
        return Err(AutoError::Read {
            path: file_of(dir, slug),
            source: std::io::Error::new(ErrorKind::NotFound, "no such workflow file"),
        });
    };
    let hash = hash(&text);
    let result = match ctx {
        Some(ctx) => validate(&text, slug, ctx),
        None => crate::validate::validate_shape(&text, slug),
    };
    Ok(Loaded { text, hash, result })
}

pub fn list(dir: &Path) -> Result<Vec<WorkflowSlug>, AutoError> {
    let entries = match std::fs::read_dir(dir) {
        Ok(entries) => entries,
        Err(err) if err.kind() == ErrorKind::NotFound => return Ok(Vec::new()),
        Err(source) => {
            return Err(AutoError::Read {
                path: dir.to_path_buf(),
                source,
            });
        }
    };
    let mut slugs = Vec::new();
    for entry in entries.flatten() {
        let path = entry.path();
        if !entry.file_type().is_ok_and(|kind| kind.is_file())
            || path.extension().and_then(|ext| ext.to_str()) != Some(EXTENSION)
        {
            continue;
        }
        let Some(slug) = path
            .file_stem()
            .and_then(|stem| stem.to_str())
            .and_then(|stem| WorkflowSlug::try_from(stem).ok())
        else {
            continue;
        };
        slugs.push(slug);
    }
    slugs.sort();
    if slugs.len() > WORKFLOWS_PER_PROJECT {
        return Err(AutoError::TooMany {
            max: WORKFLOWS_PER_PROJECT,
        });
    }
    Ok(slugs)
}

pub fn write(dir: &Path, slug: &WorkflowSlug, text: &str) -> Result<PathBuf, AutoError> {
    let path = file_of(dir, slug);
    let io = |source| AutoError::Write {
        path: path.clone(),
        source,
    };
    if text.len() > YAML_MAX {
        return Err(AutoError::TooLarge {
            path,
            bytes: u64::try_from(text.len()).unwrap_or(u64::MAX),
            max: YAML_MAX,
        });
    }
    refuse_linked_dir(dir)?;
    std::fs::create_dir_all(dir).map_err(io)?;
    let tmp = dir.join(format!(".{slug}.{EXTENSION}.tmp"));
    match std::fs::remove_file(&tmp) {
        Ok(()) => {}
        Err(err) if err.kind() == ErrorKind::NotFound => {}
        Err(err) => return Err(io(err)),
    }
    {
        let mut file = std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&tmp)
            .map_err(io)?;
        file.write_all(text.as_bytes()).map_err(io)?;
        file.sync_all().map_err(io)?;
    }
    std::fs::rename(&tmp, &path).map_err(io)?;
    Ok(path)
}

pub fn remove(dir: &Path, slug: &WorkflowSlug) -> Result<bool, AutoError> {
    let path = file_of(dir, slug);
    refuse_linked_dir(dir)?;
    match std::fs::remove_file(&path) {
        Ok(()) => Ok(true),
        Err(err) if err.kind() == ErrorKind::NotFound => Ok(false),
        Err(source) => Err(AutoError::Write { path, source }),
    }
}

fn refuse_linked_dir(dir: &Path) -> Result<(), AutoError> {
    forge_paths::project::refuse_link(dir).map_err(|err| AutoError::Write {
        path: dir.to_path_buf(),
        source: match err {
            forge_paths::PathsError::Io { source, .. } => source,
            other => std::io::Error::other(other),
        },
    })
}

pub fn hash(text: &str) -> String {
    Sha256::digest(text.as_bytes())
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect()
}
