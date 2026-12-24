use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};

use forge_core::SessionId;
use forge_paths::DataDir;
use serde_json::{Value, json};

const PLUGINS: &str = "enabledPlugins";

pub(crate) async fn settings_file(
    data: PathBuf,
    session: SessionId,
    claude_home: PathBuf,
    project_folders: Vec<PathBuf>,
) -> Option<PathBuf> {
    let work = move || write_settings(&data, session, &claude_home, &project_folders);
    tokio::task::spawn_blocking(work)
        .await
        .unwrap_or_else(|err| Err(std::io::Error::other(err)))
        .map_err(|err| tracing::warn!(%err, "the head starts with the person's own skills"))
        .ok()
}

fn write_settings(
    data: &Path,
    session: SessionId,
    claude_home: &Path,
    project_folders: &[PathBuf],
) -> std::io::Result<PathBuf> {
    let dir = DataDir::from_flag(data)
        .and_then(|data| data.tmp_dir())
        .map_err(std::io::Error::other)?;
    let file = dir.join(format!("head-{}.json", session.0));
    std::fs::write(
        &file,
        lean_settings(claude_home, project_folders).to_string(),
    )?;
    Ok(file)
}

fn lean_settings(claude_home: &Path, project_folders: &[PathBuf]) -> Value {
    let mut skills = skill_names(&claude_home.join("skills"));
    let mut plugins = plugins_on(&claude_home.join("settings.json"));
    if !plugins.is_empty() {
        let installed = read_json(&claude_home.join("plugins/installed_plugins.json"));
        plugins.retain(|id| has_no_hooks(&installed, id));
    }
    for folder in project_folders.iter().flat_map(|folder| up_to_repo(folder)) {
        let own = folder.join(".claude");
        for name in skill_names(&own.join("skills")) {
            skills.remove(&name);
        }
        for name in command_names(&own.join("commands")) {
            skills.remove(&name);
        }
        for file in ["settings.json", "settings.local.json"] {
            for id in plugins_on(&own.join(file)) {
                plugins.remove(&id);
            }
        }
    }
    let skills: BTreeMap<_, _> = skills.into_iter().map(|name| (name, "off")).collect();
    let plugins: BTreeMap<_, _> = plugins.into_iter().map(|id| (id, false)).collect();
    json!({
        "disableClaudeAiConnectors": true,
        "skillOverrides": skills,
        PLUGINS: plugins,
    })
}

fn skill_names(skills: &Path) -> BTreeSet<String> {
    let synced = skills.join("synced");
    let mut folders = vec![skills.to_path_buf()];
    folders.extend(entries(&synced));
    folders
        .iter()
        .flat_map(|folder| entries(folder))
        .filter(|folder| folder.join("SKILL.md").is_file())
        .filter_map(|folder| Some(folder.file_name()?.to_str()?.to_owned()))
        .collect()
}

fn command_names(commands: &Path) -> BTreeSet<String> {
    let mut files = entries(commands);
    files.extend(files.clone().iter().flat_map(|folder| entries(folder)));
    files
        .iter()
        .filter(|file| file.extension().is_some_and(|ext| ext == "md"))
        .filter_map(|file| Some(file.file_stem()?.to_str()?.to_owned()))
        .collect()
}

fn up_to_repo(folder: &Path) -> impl Iterator<Item = &Path> {
    let repo = folder.ancestors().find(|at| at.join(".git").is_dir());
    let last = repo.unwrap_or(folder);
    folder
        .ancestors()
        .take_while(move |at| at.starts_with(last))
}

fn has_no_hooks(installed: &Value, id: &str) -> bool {
    let copies = installed["plugins"][id].as_array();
    copies.is_some_and(|copies| {
        !copies.is_empty()
            && copies.iter().all(|copy| {
                let Some(root) = copy["installPath"].as_str().map(Path::new) else {
                    return false;
                };
                let manifest = read_json(&root.join(".claude-plugin/plugin.json"));
                root.is_dir() && !root.join("hooks").exists() && manifest.get("hooks").is_none()
            })
    })
}

fn read_json(file: &Path) -> Value {
    let Ok(bytes) = std::fs::read(file) else {
        return Value::Null;
    };
    let text = bytes.strip_prefix(b"\xEF\xBB\xBF").unwrap_or(&bytes);
    serde_json::from_slice(text).unwrap_or_else(|_| {
        tracing::warn!(file = %file.display(), "a Claude settings file could not be read");
        Value::Null
    })
}

fn entries(folder: &Path) -> Vec<PathBuf> {
    std::fs::read_dir(folder)
        .map(|found| found.flatten().map(|entry| entry.path()).collect())
        .unwrap_or_default()
}

fn plugins_on(settings: &Path) -> BTreeSet<String> {
    read_json(settings)[PLUGINS]
        .as_object()
        .into_iter()
        .flatten()
        .filter(|(_, on)| *on != &Value::Bool(false))
        .map(|(id, _)| id.clone())
        .collect()
}
