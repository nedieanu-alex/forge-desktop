//! Snapshot/compare auditing for writes a head made outside its own worktree.

use std::collections::BTreeMap;
use std::ffi::OsString;
use std::path::{Path, PathBuf};

use crate::GitError;
use crate::worktree::Worktrees;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EscapeAudit {
    repo: PathBuf,
    trees: BTreeMap<PathBuf, String>,
    git_metadata: String,
    main_ref: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EscapeReport {
    /// Monitored checkout or worktree paths whose tree oid changed.
    pub escaped_paths: Vec<PathBuf>,
    /// Whether shared git metadata or refs changed.
    pub git_metadata_changed: bool,
}

impl EscapeAudit {
    /// Capture tree oids for `paths` plus the hooks/config fingerprint; main only with `repo`.
    pub async fn capture(
        git: &Worktrees,
        repo: &Path,
        paths: &[PathBuf],
    ) -> Result<Self, GitError> {
        let mut trees = BTreeMap::new();
        for path in paths {
            trees.insert(path.clone(), git.tree_oid(path).await?);
        }
        Ok(EscapeAudit {
            repo: repo.to_path_buf(),
            trees,
            git_metadata: git.hooks_fingerprint(repo).await?,
            main_ref: if paths.iter().any(|path| path == repo) {
                Some(git.main_ref(repo).await?)
            } else {
                None
            },
        })
    }

    pub fn forget(&mut self, path: &Path) {
        self.trees.remove(path);
        if path == self.repo {
            self.main_ref = None;
        }
    }

    pub async fn compare(&self, git: &Worktrees) -> Result<EscapeReport, GitError> {
        let mut escaped_paths = Vec::new();
        for (path, before) in &self.trees {
            if git.tree_oid(path).await? != *before {
                escaped_paths.push(path.clone());
            }
        }
        let main_moved = match &self.main_ref {
            Some(before) => git.main_ref(&self.repo).await? != *before,
            None => false,
        };
        Ok(EscapeReport {
            escaped_paths,
            git_metadata_changed: main_moved
                || git.hooks_fingerprint(&self.repo).await? != self.git_metadata,
        })
    }
}

impl Worktrees {
    /// Hash the whole visible work tree through a private index without touching its real index.
    pub async fn tree_oid(&self, path: &Path) -> Result<String, GitError> {
        let index = self.runner().temp_path("audit-index");
        let _ = std::fs::remove_file(&index);
        self.runner()
            .ok(
                path,
                &[OsString::from("add"), OsString::from("-A")],
                Some(&index),
            )
            .await?;
        let tree = self
            .runner()
            .stdout(path, &[OsString::from("write-tree")], Some(&index))
            .await;
        let _ = std::fs::remove_file(&index);
        tree
    }

    /// Fingerprint the shared hooks, info files, worktree config and git config.
    /// Any content, name, addition or removal changes the fingerprint.
    pub async fn hooks_fingerprint(&self, repo: &Path) -> Result<String, GitError> {
        let common = self.common_git_dir(repo).await?;
        let mut hash = FNV_OFFSET;
        mix_dir(&mut hash, &common.join("hooks"), "hook")?;
        mix_dir(&mut hash, &common.join("info"), "info")?;
        mix_file(&mut hash, "config", &common.join("config"))?;
        mix_file(
            &mut hash,
            "main-worktree-config",
            &common.join("config.worktree"),
        )?;

        let worktrees = common.join("worktrees");
        let mut entries = Vec::new();
        match std::fs::read_dir(&worktrees) {
            Ok(read_dir) => {
                for entry in read_dir {
                    entries.push(entry?);
                }
            }
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => {}
            Err(err) => return Err(GitError::Io(err)),
        }
        entries.sort_by_key(std::fs::DirEntry::file_name);
        for entry in entries {
            if !entry.file_type()?.is_dir() {
                continue;
            }
            let config = entry.path().join("config.worktree");
            let bytes = match std::fs::read(config) {
                Ok(bytes) => bytes,
                Err(err) if err.kind() == std::io::ErrorKind::NotFound => continue,
                Err(err) => return Err(GitError::Io(err)),
            };
            let name = entry.file_name().to_string_lossy().as_bytes().to_vec();
            mix(&mut hash, b"worktree-config-name");
            mix(&mut hash, &(name.len() as u64).to_le_bytes());
            mix(&mut hash, &name);
            mix(&mut hash, b"worktree-config-content");
            mix(&mut hash, &(bytes.len() as u64).to_le_bytes());
            mix(&mut hash, &bytes);
        }

        Ok(format!("{hash:016x}"))
    }

    async fn main_ref(&self, repo: &Path) -> Result<String, GitError> {
        let main = self
            .runner()
            .raw(
                repo,
                &[
                    OsString::from("rev-parse"),
                    OsString::from("--verify"),
                    OsString::from("refs/heads/main"),
                ],
                None,
            )
            .await?;
        Ok(if main.status.success() {
            String::from_utf8_lossy(&main.stdout).into_owned()
        } else {
            String::new()
        })
    }
}

fn mix_dir(hash: &mut u64, dir: &Path, label: &str) -> Result<(), GitError> {
    let mut entries = Vec::new();
    match std::fs::read_dir(dir) {
        Ok(read_dir) => {
            for entry in read_dir {
                entries.push(entry?);
            }
        }
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => {}
        Err(err) => return Err(GitError::Io(err)),
    }
    entries.sort_by_key(std::fs::DirEntry::file_name);
    for entry in entries {
        let name = entry.file_name().to_string_lossy().as_bytes().to_vec();
        mix(hash, format!("{label}-name").as_bytes());
        mix(hash, &(name.len() as u64).to_le_bytes());
        mix(hash, &name);
        let file_type = entry.file_type()?;
        if file_type.is_file() || file_type.is_symlink() {
            let bytes = std::fs::read(entry.path())?;
            mix(hash, format!("{label}-content").as_bytes());
            mix(hash, &(bytes.len() as u64).to_le_bytes());
            mix(hash, &bytes);
        } else {
            mix(hash, format!("{label}-nonfile").as_bytes());
        }
    }
    Ok(())
}

fn mix_file(hash: &mut u64, label: &str, path: &Path) -> Result<(), GitError> {
    mix(hash, label.as_bytes());
    match std::fs::read(path) {
        Ok(bytes) => {
            mix(hash, &(bytes.len() as u64).to_le_bytes());
            mix(hash, &bytes);
        }
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => mix(hash, b"absent"),
        Err(err) => return Err(GitError::Io(err)),
    }
    Ok(())
}

const FNV_OFFSET: u64 = 0xcbf2_9ce4_8422_2325;
const FNV_PRIME: u64 = 0x0000_0100_0000_01b3;

fn mix(hash: &mut u64, bytes: &[u8]) {
    for byte in bytes {
        *hash ^= u64::from(*byte);
        *hash = hash.wrapping_mul(FNV_PRIME);
    }
}
