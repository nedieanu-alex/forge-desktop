use std::collections::HashSet;
use std::path::{Path, PathBuf};

use forge_core::SessionId;
use forge_core::browser::{BrowserError, TabId, TabOwner};
use serde_json::Value;

pub trait ViewHost: Send + Sync + std::fmt::Debug {
    fn attached(&self) -> bool;

    fn open_view(
        &self,
        tab: TabId,
        owner: TabOwner,
        profile: PathBuf,
        url: String,
    ) -> Result<(), BrowserError>;

    fn close_view(&self, tab: TabId);
}

fn browser_dir(project_root: &Path) -> PathBuf {
    project_root.join(".forge").join("browser")
}

pub fn profile_dir(project_root: &Path) -> PathBuf {
    browser_dir(project_root).join("profile")
}

pub fn agent_profile_dir(project_root: &Path, session: SessionId) -> PathBuf {
    browser_dir(project_root)
        .join("agents")
        .join(session.0.to_string())
}

pub fn remove_agent_profile(project_root: &Path, session: SessionId) -> std::io::Result<bool> {
    let agents = browser_dir(project_root).join("agents");
    let dir = agent_profile_dir(project_root, session);
    match std::fs::symlink_metadata(&dir) {
        Ok(meta) if meta.is_dir() && dir.parent() == Some(agents.as_path()) => {
            std::fs::remove_dir_all(&dir)?;
            Ok(true)
        }
        Ok(_) => Ok(false),
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => Ok(false),
        Err(err) => Err(err),
    }
}

pub fn view_profile(project_root: &Path, owner: TabOwner) -> PathBuf {
    match owner {
        TabOwner::User => profile_dir(project_root),
        TabOwner::Agent { session } => agent_profile_dir(project_root, session),
    }
}

pub fn marker_url(tab: TabId) -> String {
    format!("about:blank#forge-tab-{}", tab.0)
}

pub fn page_target_ids(targets: &Value) -> HashSet<String> {
    pages(targets)
        .map(|(id, _)| id.to_owned())
        .collect::<HashSet<_>>()
}

pub fn find_view_target(targets: &Value, marker: &str, known: &HashSet<String>) -> Option<String> {
    let fresh = pages(targets)
        .filter(|(id, _)| !known.contains(*id))
        .collect::<Vec<_>>();
    if let Some((id, _)) = fresh.iter().find(|(_, url)| *url == marker) {
        return Some((*id).to_owned());
    }
    match fresh.as_slice() {
        [(id, url)] if url.starts_with("about:blank") => Some((*id).to_owned()),
        _ => None,
    }
}

fn pages(targets: &Value) -> impl Iterator<Item = (&str, &str)> {
    targets
        .get("targetInfos")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter(|info| info.get("type").and_then(Value::as_str) == Some("page"))
        .filter_map(|info| {
            Some((
                info.get("targetId")?.as_str()?,
                info.get("url").and_then(Value::as_str).unwrap_or(""),
            ))
        })
}
