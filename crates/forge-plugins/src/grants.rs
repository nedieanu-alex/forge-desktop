use std::collections::{BTreeMap, BTreeSet};

use forge_core::ipc_plugins::GrantState;
use forge_core::surface::Class;
use forge_plugin_api::{self as api, DeclaredClass, Manifest, ProjectAccess};
use forge_store::GrantState as Stored;

use crate::PluginError;

pub type StoredGrants = BTreeMap<String, Stored>;

pub const PROJECT_READ: &str = "project:read";
pub const PROJECT_WRITE: &str = "project:write";

pub fn class(declared: DeclaredClass) -> Option<Class> {
    match declared {
        DeclaredClass::Read => Some(Class::Read),
        DeclaredClass::Write => Some(Class::Write),
        DeclaredClass::External => Some(Class::External),
        DeclaredClass::Destructive => Some(Class::Destructive),
        DeclaredClass::Admin => None,
    }
}

pub fn declared(class: Class) -> DeclaredClass {
    match class {
        Class::Read => DeclaredClass::Read,
        Class::Write => DeclaredClass::Write,
        Class::External => DeclaredClass::External,
        Class::Destructive => DeclaredClass::Destructive,
        Class::Admin => DeclaredClass::Admin,
    }
}

pub fn tool_key(tool: &str, class: Class) -> String {
    api::tool_key(tool, declared(class))
}

pub fn command_key(command: &str, class: Class) -> String {
    api::command_key(command, declared(class))
}

pub fn action_key(panel: &str, action: &str, class: Class) -> String {
    api::action_key(panel, action, declared(class))
}

pub fn project_key(access: ProjectAccess) -> Option<&'static str> {
    match access {
        ProjectAccess::None => None,
        ProjectAccess::Read => Some(PROJECT_READ),
        ProjectAccess::Write => Some(PROJECT_WRITE),
    }
}

fn titles(manifest: &Manifest) -> BTreeMap<String, String> {
    let mut titles = BTreeMap::new();
    if let Some(key) = project_key(manifest.permissions.project) {
        titles.insert(key.to_owned(), "the open project's folder".to_owned());
    }
    for tool in &manifest.tools {
        titles.insert(
            api::tool_key(&tool.name, tool.class),
            format!("tool {}", tool.title),
        );
    }
    for command in &manifest.commands {
        titles.insert(
            api::command_key(&command.id, command.class),
            format!("command {}", command.title),
        );
    }
    for panel in &manifest.panels {
        for action in &panel.actions {
            titles.insert(
                api::action_key(&panel.id, &action.id, action.class),
                format!("{} action {}", panel.title, action.title),
            );
        }
    }
    titles
}

pub fn active_keys(manifest: &Manifest) -> BTreeMap<String, String> {
    let mut titles = titles(manifest);
    api::active_keys(manifest)
        .into_iter()
        .filter(|key| !key.ends_with(":admin"))
        .map(|key| {
            let what = titles.remove(&key).unwrap_or_else(|| key.clone());
            (key, what)
        })
        .collect()
}

pub fn inactive_keys(manifest: &Manifest) -> BTreeMap<String, String> {
    api::inactive_keys(manifest)
        .into_iter()
        .map(|key| {
            let what = match key.split_once(':') {
                Some(("net", origin)) => format!("network {origin}"),
                Some(("secret", name)) => format!("secret {name}"),
                Some(("event", topic)) => format!("event {topic}"),
                _ => key.clone(),
            };
            (key, format!("{what} (not used by this Forge yet)"))
        })
        .collect()
}

pub fn state(key: &str, stored: &StoredGrants) -> GrantState {
    match stored.get(key) {
        Some(Stored::Granted) => GrantState::Granted,
        Some(Stored::Off) => GrantState::Off,
        None => GrantState::Pending,
    }
}

pub fn pending(active: &BTreeMap<String, String>, stored: &StoredGrants) -> BTreeSet<String> {
    api::pending(
        &active.keys().cloned().collect(),
        &stored.keys().cloned().collect(),
    )
}

pub fn granted(active: &BTreeMap<String, String>, stored: &StoredGrants) -> Vec<String> {
    active
        .keys()
        .filter(|key| stored.get(*key) == Some(&Stored::Granted))
        .cloned()
        .collect()
}

pub fn consent(
    active: &BTreeMap<String, String>,
    stored: &StoredGrants,
    accept: &[String],
    rev: u64,
) -> Result<Vec<(String, Stored)>, PluginError> {
    let waiting = pending(active, stored);
    let shown: BTreeSet<String> = accept.iter().cloned().collect();
    if shown != waiting {
        return Err(PluginError::Stale { current: rev });
    }
    Ok(waiting
        .into_iter()
        .map(|key| (key, Stored::Granted))
        .collect())
}

pub fn change(
    active: &BTreeMap<String, String>,
    keys: &[String],
    on: bool,
) -> Result<Vec<(String, Stored)>, PluginError> {
    let state = if on { Stored::Granted } else { Stored::Off };
    keys.iter()
        .map(|key| {
            if active.contains_key(key) {
                Ok((key.clone(), state))
            } else {
                Err(PluginError::NoEntry {
                    kind: "permission",
                    name: key.clone(),
                })
            }
        })
        .collect()
}
