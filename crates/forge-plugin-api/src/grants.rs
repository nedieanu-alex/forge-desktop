use std::collections::BTreeSet;

use crate::types::{DeclaredClass, Manifest, ProjectAccess};

pub type GrantKey = String;

pub const PROMPTS_KEY: &str = "prompts";

fn class_suffix(class: DeclaredClass) -> &'static str {
    match class {
        DeclaredClass::Read => "",
        DeclaredClass::Write => ":write",
        DeclaredClass::External => ":external",
        DeclaredClass::Destructive => ":destructive",
        DeclaredClass::Admin => ":admin",
    }
}

pub fn tool_key(tool: &str, class: DeclaredClass) -> GrantKey {
    format!("tool:{tool}{}", class_suffix(class))
}

pub fn command_key(command: &str, class: DeclaredClass) -> GrantKey {
    format!("command:{command}{}", class_suffix(class))
}

pub fn action_key(panel: &str, action: &str, class: DeclaredClass) -> GrantKey {
    format!("action:{panel}.{action}{}", class_suffix(class))
}

pub fn active_keys(manifest: &Manifest) -> BTreeSet<GrantKey> {
    let mut keys = BTreeSet::new();
    for tool in &manifest.tools {
        keys.insert(tool_key(&tool.name, tool.class));
    }
    for command in &manifest.commands {
        keys.insert(command_key(&command.id, command.class));
    }
    for panel in &manifest.panels {
        for action in &panel.actions {
            keys.insert(action_key(&panel.id, &action.id, action.class));
        }
    }
    match manifest.permissions.project {
        ProjectAccess::None => {}
        ProjectAccess::Read => {
            keys.insert("project:read".to_owned());
        }
        ProjectAccess::Write => {
            keys.insert("project:write".to_owned());
        }
    }
    keys
}

pub fn inactive_keys(manifest: &Manifest) -> BTreeSet<GrantKey> {
    let p = &manifest.permissions;
    let mut keys = BTreeSet::new();
    keys.extend(p.network.iter().map(|origin| format!("net:{origin}")));
    keys.extend(p.secrets.iter().map(|name| format!("secret:{name}")));
    keys.extend(p.events.iter().map(|topic| format!("event:{topic}")));
    if p.prompts {
        keys.insert(PROMPTS_KEY.to_owned());
    }
    keys
}

pub fn pending(declared: &BTreeSet<GrantKey>, stored: &BTreeSet<GrantKey>) -> BTreeSet<GrantKey> {
    declared.difference(stored).cloned().collect()
}
