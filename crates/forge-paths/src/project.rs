//! The `.forge/` folder inside a project: tools, caches and temp files an agent working on
//! the project may create. Everything here stays inside the project.

use std::path::{Path, PathBuf};

use crate::PathsError;

const FORGE_DIR: &str = ".forge";
pub const WORKFLOWS_DIR: &str = ".forge-workflows";
const SUB_DIRS: [&str; 7] = [
    "tools",
    "cache",
    "tmp",
    "browser",
    "android",
    "index",
    "worktrees",
];
const WRITTEN_INSIDE: [&str; 7] = [
    ".gitignore",
    "skills",
    "roles",
    "trash",
    "attachments",
    "canvases",
    "evidence",
];

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProjectDirs {
    root: PathBuf,
}

impl ProjectDirs {
    /// Open a project folder. It must exist and be a folder; the path is made absolute.
    pub fn open(root: &Path) -> Result<Self, PathsError> {
        let absolute = if root.is_absolute() {
            root.to_path_buf()
        } else {
            std::env::current_dir()
                .map_err(PathsError::CurrentDir)?
                .join(root)
        };
        if !absolute.is_dir() {
            return Err(PathsError::NotADirectory(absolute));
        }
        Ok(ProjectDirs { root: absolute })
    }

    /// Create `.forge/*` and `.forge/.gitignore` (`*`), and add `/.forge/` to the local git
    /// exclude file when this is a git checkout. Safe to call again; existing files are left
    /// alone. The project's own `.gitignore` is never touched.
    pub fn ensure(&self) -> Result<(), PathsError> {
        let forge = self.forge_dir();
        refuse_link(&forge)?;
        for name in SUB_DIRS.iter().chain(&WRITTEN_INSIDE) {
            refuse_link(&forge.join(name))?;
        }
        create_dir(&forge)?;
        for name in SUB_DIRS {
            create_dir(&forge.join(name))?;
        }
        let ignore = forge.join(".gitignore");
        if !ignore.exists() {
            std::fs::write(&ignore, "*\n").map_err(|source| PathsError::Io {
                path: ignore,
                source,
            })?;
        }
        ensure_git_exclude(&self.root)
    }

    pub fn root(&self) -> &Path {
        &self.root
    }

    pub fn forge_dir(&self) -> PathBuf {
        self.root.join(FORGE_DIR)
    }

    pub fn workflows_dir(&self) -> PathBuf {
        self.root.join(WORKFLOWS_DIR)
    }

    pub fn skills_dir(&self) -> PathBuf {
        self.forge_dir().join("skills")
    }

    pub fn roles_dir(&self) -> PathBuf {
        self.forge_dir().join("roles")
    }

    pub fn trash_dir(&self) -> PathBuf {
        self.forge_dir().join("trash")
    }

    pub fn tools(&self) -> PathBuf {
        self.forge_dir().join("tools")
    }

    pub fn cache(&self) -> PathBuf {
        self.forge_dir().join("cache")
    }

    pub fn tmp(&self) -> PathBuf {
        self.forge_dir().join("tmp")
    }

    pub fn browser(&self) -> PathBuf {
        self.forge_dir().join("browser")
    }

    /// Images stored for chat messages, one folder per `scope` (`draft` or `s<session id>`).
    pub fn attachments(&self, scope: &str) -> PathBuf {
        self.forge_dir().join("attachments").join(scope)
    }

    pub fn canvases(&self) -> PathBuf {
        self.forge_dir().join("canvases")
    }

    pub fn canvas_view_profile(&self) -> PathBuf {
        self.browser().join("canvas")
    }

    pub fn evidence(&self) -> PathBuf {
        self.forge_dir().join("evidence")
    }

    pub fn android(&self) -> PathBuf {
        self.forge_dir().join("android")
    }

    pub fn index(&self) -> PathBuf {
        self.forge_dir().join("index")
    }

    pub fn worktrees(&self) -> PathBuf {
        self.forge_dir().join("worktrees")
    }

    pub fn head_worktree(&self, slug: &str) -> PathBuf {
        self.worktrees().join(slug)
    }

    pub fn head_scratch(&self, slug: &str) -> PathBuf {
        self.worktrees().join(format!("{slug}.scratch"))
    }
}

pub fn refuse_link(path: &Path) -> Result<(), PathsError> {
    let failed = |source| PathsError::Io {
        path: path.to_path_buf(),
        source,
    };
    match std::fs::symlink_metadata(path) {
        Ok(meta) if meta.file_type().is_symlink() => Err(failed(std::io::Error::other(
            "this is a link to another place; Forge will not write through it. Remove the link.",
        ))),
        Ok(_) => Ok(()),
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(err) => Err(failed(err)),
    }
}

fn belongs_to_project(root: &Path, gitdir: &Path, common: &Path) -> bool {
    let real = |path: &Path| std::fs::canonicalize(path).ok();
    let (Some(real_root), Some(real_common)) = (real(root), real(common)) else {
        return false;
    };
    if real_common.starts_with(&real_root) {
        return true;
    }
    let listed =
        real(gitdir).is_some_and(|dir| dir.parent() == Some(&real_common.join("worktrees")));
    listed
        && std::fs::read_to_string(gitdir.join("gitdir")).is_ok_and(|back| {
            let back = real(&gitdir.join(back.trim()));
            back.is_some() && back == real(&root.join(".git"))
        })
}

/// Add `/.forge/` to the repository's local exclude file when the project is a git checkout.
/// A non-git folder has nothing to exclude from and is left alone. Linked worktrees store their
/// common git dir in the worktree gitdir's `commondir` file.
fn ensure_git_exclude(root: &Path) -> Result<(), PathsError> {
    let Some((gitdir, common)) = git_dirs(root)? else {
        return Ok(());
    };
    let info = common.join("info");
    let exclude = info.join("exclude");
    if !belongs_to_project(root, &gitdir, &common)
        || refuse_link(&info).is_err()
        || refuse_link(&exclude).is_err()
    {
        return Ok(());
    }
    create_dir(&info)?;
    let mut bytes = match std::fs::read(&exclude) {
        Ok(bytes) => bytes,
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => Vec::new(),
        Err(source) => {
            return Err(PathsError::Io {
                path: exclude,
                source,
            });
        }
    };
    let present = bytes.split(|byte| *byte == b'\n').any(|line| {
        let line = line.strip_suffix(b"\r").unwrap_or(line);
        line == b"/.forge/"
    });
    if !present {
        if !bytes.is_empty() && !bytes.ends_with(b"\n") {
            bytes.push(b'\n');
        }
        bytes.extend_from_slice(b"/.forge/\n");
        std::fs::write(&exclude, bytes).map_err(|source| PathsError::Io {
            path: exclude,
            source,
        })?;
    }
    Ok(())
}

fn git_dirs(root: &Path) -> Result<Option<(PathBuf, PathBuf)>, PathsError> {
    let dotgit = root.join(".git");
    if dotgit.is_dir() {
        return Ok(Some((dotgit.clone(), dotgit)));
    }
    if !dotgit.is_file() {
        return Ok(None);
    }
    let text = std::fs::read_to_string(&dotgit).map_err(|source| PathsError::Io {
        path: dotgit.clone(),
        source,
    })?;
    let Some(gitdir_text) = text.trim().strip_prefix("gitdir:") else {
        return Ok(None);
    };
    let raw_gitdir = PathBuf::from(gitdir_text.trim());
    let gitdir = if raw_gitdir.is_absolute() {
        raw_gitdir
    } else {
        root.join(raw_gitdir)
    };
    let commondir_file = gitdir.join("commondir");
    let common = match std::fs::read_to_string(&commondir_file) {
        Ok(text) => {
            let raw = PathBuf::from(text.trim());
            if raw.is_absolute() {
                raw
            } else {
                gitdir.join(raw)
            }
        }
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => gitdir.clone(),
        Err(source) => {
            return Err(PathsError::Io {
                path: commondir_file,
                source,
            });
        }
    };
    Ok(Some((gitdir, common)))
}

fn create_dir(dir: &Path) -> Result<(), PathsError> {
    if dir.exists() && !dir.is_dir() {
        return Err(PathsError::NotADirectory(dir.to_path_buf()));
    }
    std::fs::create_dir_all(dir).map_err(|source| PathsError::Create {
        path: dir.to_path_buf(),
        source,
    })
}
