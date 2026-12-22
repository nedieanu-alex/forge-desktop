//! A parked workspace on disk: `<data>/workspaces/<project id>/workspace.json` plus one
//! `unsaved/<n>.txt` per unsaved editor buffer. Everything is written with a temp file and a
//! rename, so a crash leaves the previous state or the new one, never half of either.

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::io::Write as _;
use std::path::Path;
use std::sync::{Mutex, MutexGuard, PoisonError};

use forge_core::ProjectId;
use forge_paths::DataDir;
use forge_ui::workspace::{ListedWorkspace, ParkedWorkspace, WorkspaceHome, judge_home};

const JSON_FILE: &str = "workspace.json";
const UNSAVED_DIR: &str = "unsaved";

fn write_atomic(path: &Path, bytes: &[u8]) -> std::io::Result<()> {
    let temp = path.with_extension("tmp");
    {
        let mut file = std::fs::File::create(&temp)?;
        file.write_all(bytes)?;
        file.sync_all()?;
    }
    std::fs::rename(&temp, path)
}

/// Write one project's workspace, replacing what was there and removing buffer files that no
/// longer belong to it.
pub fn write(
    data: &DataDir,
    project: ProjectId,
    json: &str,
    unsaved: &[(u32, String)],
) -> std::io::Result<()> {
    let folder = data.workspace_path(project.0);
    let unsaved_dir = folder.join(UNSAVED_DIR);
    std::fs::create_dir_all(&unsaved_dir)?;
    let mut keep = BTreeSet::new();
    for (index, text) in unsaved {
        let name = format!("{index}.txt");
        write_atomic(&unsaved_dir.join(&name), text.as_bytes())?;
        keep.insert(name);
    }
    write_atomic(&folder.join(JSON_FILE), json.as_bytes())?;
    for entry in std::fs::read_dir(&unsaved_dir)?.flatten() {
        let name = entry.file_name().to_string_lossy().into_owned();
        if !keep.contains(&name) {
            let _ = std::fs::remove_file(entry.path());
        }
    }
    Ok(())
}

pub type Saved = (String, Vec<(u32, String)>);

fn holds_text((json, unsaved): &Saved) -> bool {
    !unsaved.is_empty() || forge_ui::workspace::json_holds_text(json)
}

fn typed_text((json, unsaved): &Saved) -> bool {
    !unsaved.is_empty()
        || serde_json::from_str::<ParkedWorkspace>(json)
            .is_ok_and(|workspace| workspace.holds_typed_text())
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

pub struct WaitingSaves {
    data: DataDir,
    waiting: Mutex<BTreeMap<i64, Saved>>,
    disk: Mutex<()>,
}

impl WaitingSaves {
    pub fn new(data: DataDir) -> Self {
        Self {
            data,
            waiting: Mutex::default(),
            disk: Mutex::default(),
        }
    }

    pub fn data(&self) -> &DataDir {
        &self.data
    }

    pub fn put(&self, project: ProjectId, json: String, unsaved: Vec<(u32, String)>) {
        lock(&self.waiting).insert(project.0, (json, unsaved));
    }

    pub fn forget(&self, project: ProjectId) {
        lock(&self.waiting).remove(&project.0);
    }

    pub fn read(&self, project: ProjectId) -> Option<Saved> {
        let _disk = lock(&self.disk);
        let waiting = lock(&self.waiting).get(&project.0).cloned();
        waiting.or_else(|| read(&self.data, project))
    }

    pub fn finish(&self) -> Result<(), String> {
        let _disk = lock(&self.disk);
        let all = std::mem::take(&mut *lock(&self.waiting));
        let mut lost = None;
        for (project, saved) in all {
            let Err(err) = write(&self.data, ProjectId(project), &saved.0, &saved.1) else {
                continue;
            };
            tracing::warn!(%err, project, "cannot save a parked workspace");
            if typed_text(&saved) {
                lost.get_or_insert(err.to_string());
            }
            lock(&self.waiting).entry(project).or_insert(saved);
        }
        lost.map_or(Ok(()), Err)
    }
}

/// One project's saved workspace: its JSON and the unsaved buffer texts by tab number. `None`
/// when nothing was saved or the folder cannot be read.
pub fn read(data: &DataDir, project: ProjectId) -> Option<Saved> {
    let folder = data.workspace_path(project.0);
    let json = std::fs::read_to_string(folder.join(JSON_FILE)).ok()?;
    let mut unsaved = Vec::new();
    if let Ok(entries) = std::fs::read_dir(folder.join(UNSAVED_DIR)) {
        for entry in entries.flatten() {
            let path = entry.path();
            let index = path
                .file_stem()
                .and_then(|stem| stem.to_str())
                .and_then(|stem| stem.parse::<u32>().ok());
            if path.extension().is_some_and(|ext| ext == "txt")
                && let Some(index) = index
                && let Ok(text) = std::fs::read_to_string(&path)
            {
                unsaved.push((index, text));
            }
        }
    }
    unsaved.sort_by_key(|(index, _)| *index);
    Some((json, unsaved))
}

pub fn delete(data: &DataDir, project: ProjectId) -> std::io::Result<()> {
    match std::fs::remove_dir_all(data.workspace_path(project.0)) {
        Err(err) if err.kind() != std::io::ErrorKind::NotFound => Err(err),
        _ => Ok(()),
    }
}

pub fn list(data: &DataDir) -> Vec<(ProjectId, bool)> {
    let Ok(entries) = std::fs::read_dir(data.workspaces_path()) else {
        return Vec::new();
    };
    let mut found = Vec::new();
    for entry in entries.flatten() {
        let Some(id) = entry
            .file_name()
            .to_str()
            .and_then(|name| name.parse::<i64>().ok())
        else {
            continue;
        };
        let project = ProjectId(id);
        let holds = read(data, project).is_some_and(|saved| holds_text(&saved));
        found.push((project, holds));
    }
    found.sort_by_key(|(project, _)| project.0);
    found
}

fn missing_key(project: ProjectId) -> String {
    format!("ui.first_missing.{}", project.0)
}

pub fn homes(data: &DataDir, now_ms: i64) -> Vec<ListedWorkspace> {
    use forge_store::Store as _;
    let listed = list(data);
    let present = |listed: Vec<(ProjectId, bool)>| {
        listed
            .into_iter()
            .map(|(project, holds_text)| ListedWorkspace {
                project,
                holds_text,
                home: WorkspaceHome::Present,
            })
            .collect()
    };
    let Ok(store) = forge_store::SqliteStore::open(&data.db_path()) else {
        return present(listed);
    };
    let Ok(projects) = store.projects() else {
        return present(listed);
    };
    let roots: HashMap<ProjectId, bool> = projects
        .iter()
        .map(|project| (project.id, project.root.is_dir()))
        .collect();
    listed
        .into_iter()
        .map(|(project, holds_text)| {
            let key = missing_key(project);
            let first = store
                .kv_get(&key)
                .ok()
                .flatten()
                .and_then(|value| value.parse::<i64>().ok());
            let (home, keep) = judge_home(roots.get(&project).copied(), first, now_ms);
            if keep != first {
                let value = keep.map(|since| since.to_string()).unwrap_or_default();
                if let Err(err) = store.kv_set(&key, &value) {
                    tracing::warn!("cannot note when {} went missing: {err}", project.0);
                }
            }
            ListedWorkspace {
                project,
                holds_text,
                home,
            }
        })
        .collect()
}
