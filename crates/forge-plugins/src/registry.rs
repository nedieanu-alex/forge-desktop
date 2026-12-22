use std::collections::BTreeMap;
use std::sync::{Arc, PoisonError, RwLock};

use forge_core::agent::AgentMode;
use forge_core::ipc_plugins::{PluginId, PluginState};
use forge_core::surface::owned_schema::{OwnedProp, OwnedSchema, OwnedTy};
use forge_core::surface::plugins::{DynamicAction, EntryRef, FEATURE};
use forge_core::surface::{Class, DynamicLine, FindKind};
use forge_plugin_api::{InputProp, InputType, Manifest, ToolDecl, dynamic_id};
use forge_store::{GrantState as Stored, PluginRecord, Store};

use crate::PluginError;
use crate::grants::{self, StoredGrants};

#[derive(Debug, Clone)]
pub struct Loaded {
    pub record: PluginRecord,
    pub manifest: Option<Manifest>,
    pub grants: StoredGrants,
    pub blocked: Option<String>,
}

#[derive(Debug, Clone, Default)]
pub struct Snapshot {
    pub plugins: BTreeMap<String, Arc<Loaded>>,
}

#[derive(Debug, Default)]
pub struct Registry {
    snap: RwLock<Arc<Snapshot>>,
}

pub type States<'a> = &'a dyn Fn(&str) -> PluginState;

pub fn load(store: &dyn Store) -> Result<Snapshot, PluginError> {
    let mut plugins = BTreeMap::new();
    for record in store.plugins()? {
        let mut blocked = None;
        let manifest = match serde_json::from_str::<Manifest>(&record.manifest_json) {
            Ok(manifest) => Some(manifest),
            Err(err) => {
                blocked = Some(format!("its stored manifest cannot be read: {err}"));
                None
            }
        };
        let grants = match store.plugin_grants(&record.id) {
            Ok(rows) => rows.into_iter().collect(),
            Err(err) => {
                blocked = Some(format!("its permissions cannot be read: {err}"));
                StoredGrants::new()
            }
        };
        plugins.insert(
            record.id.clone(),
            Arc::new(Loaded {
                record,
                manifest,
                grants,
                blocked,
            }),
        );
    }
    Ok(Snapshot { plugins })
}

fn bound<T: Copy>(value: Option<T>, name: &str, what: &str) -> Result<T, String> {
    value.ok_or_else(|| format!("input `{name}` needs `{what}`"))
}

fn owned_ty(name: &str, prop: &InputProp) -> Result<OwnedTy, String> {
    let len = |p: &InputProp| bound(p.max_len, name, "max_len");
    Ok(match prop.ty {
        InputType::Str => OwnedTy::Str {
            max_len: len(prop)?,
        },
        InputType::Enum => OwnedTy::Enum(
            prop.values
                .clone()
                .ok_or_else(|| format!("input `{name}` needs `values`"))?,
        ),
        InputType::Int => OwnedTy::Int {
            min: bound(prop.min, name, "min")?,
            max: bound(prop.max, name, "max")?,
        },
        InputType::Num => OwnedTy::Num {
            min: bound(prop.min, name, "min")? as f64,
            max: bound(prop.max, name, "max")? as f64,
        },
        InputType::Bool => OwnedTy::Bool,
        InputType::StrList => OwnedTy::StrList {
            max_items: bound(prop.max_items, name, "max_items")?,
            max_len: len(prop)?,
        },
        InputType::IntList => OwnedTy::IntList {
            max_items: bound(prop.max_items, name, "max_items")?,
            min: bound(prop.min, name, "min")?,
            max: bound(prop.max, name, "max")?,
        },
    })
}

pub fn schema(tool: &ToolDecl) -> Result<OwnedSchema, String> {
    let props = tool
        .input
        .iter()
        .map(|(name, prop)| {
            Ok(OwnedProp {
                name: name.clone(),
                ty: owned_ty(name, prop)?,
                required: prop.required,
                help: prop.help.clone(),
            })
        })
        .collect::<Result<Vec<_>, String>>()?;
    let schema = OwnedSchema { props };
    schema.check_subset().map_err(|err| err.to_string())?;
    Ok(schema)
}

impl Loaded {
    pub fn id(&self) -> Result<PluginId, PluginError> {
        PluginId::try_from(self.record.id.as_str()).map_err(|_| PluginError::NotFound)
    }

    pub fn manifest(&self) -> Result<&Manifest, PluginError> {
        if let Some(reason) = &self.blocked {
            return Err(PluginError::Unavailable(format!(
                "plugin {} is blocked: {reason}",
                self.record.id
            )));
        }
        self.manifest.as_ref().ok_or(PluginError::NotFound)
    }

    pub fn ready(&self, key: Option<&str>, state: &PluginState) -> Result<(), PluginError> {
        self.manifest()?;
        if !self.record.enabled {
            return Err(PluginError::Off);
        }
        match key.map(|key| (key, self.grants.get(key))) {
            None | Some((_, Some(Stored::Granted))) => {}
            Some((key, Some(Stored::Off))) => {
                return Err(PluginError::NotGranted {
                    key: key.to_owned(),
                });
            }
            Some((key, None)) => {
                return Err(PluginError::Pending {
                    key: key.to_owned(),
                    version: self.record.version.clone(),
                });
            }
        }
        match state {
            PluginState::Crashed { message, .. } => Err(PluginError::Crashed {
                message: message.clone(),
            }),
            PluginState::Blocked { reason } | PluginState::Unavailable { reason } => {
                Err(PluginError::Unavailable(reason.clone()))
            }
            PluginState::Off
            | PluginState::Ready
            | PluginState::Starting
            | PluginState::Running
            | PluginState::Hung => Ok(()),
        }
    }

    pub fn tool(&self, tool: &str) -> Result<(&ToolDecl, Class), PluginError> {
        let decl = self
            .manifest()?
            .tools
            .iter()
            .find(|decl| decl.name == tool)
            .ok_or_else(|| PluginError::NoEntry {
                kind: "tool",
                name: tool.to_owned(),
            })?;
        let class = grants::class(decl.class).ok_or_else(admin_refused)?;
        Ok((decl, class))
    }

    pub fn has(&self, key: &str) -> bool {
        self.grants.get(key) == Some(&Stored::Granted)
    }

    fn action(&self, decl: &ToolDecl, class: Class) -> Result<DynamicAction, PluginError> {
        Ok(DynamicAction {
            id: dynamic_id(&self.record.id, &decl.name),
            plugin: self.id()?,
            tool: decl.name.clone(),
            class,
            schema: schema(decl).map_err(|why| {
                PluginError::Unavailable(format!("tool {} cannot be offered: {why}", decl.name))
            })?,
            help: decl.help.clone(),
            label: decl.title.clone(),
            deadline_s: decl.timeout_s,
        })
    }
}

fn admin_refused() -> PluginError {
    PluginError::Unavailable("admin entries are never offered by plugins".to_owned())
}

fn matches(query: Option<&str>, action: &DynamicAction) -> bool {
    query.is_none_or(|query| {
        let query = query.to_lowercase();
        [&action.id, &action.help, &action.label]
            .iter()
            .any(|text| text.to_lowercase().contains(&query))
    })
}

impl Registry {
    pub fn replace(&self, snapshot: Snapshot) {
        *self.snap.write().unwrap_or_else(PoisonError::into_inner) = Arc::new(snapshot);
    }

    pub fn snapshot(&self) -> Arc<Snapshot> {
        Arc::clone(&self.snap.read().unwrap_or_else(PoisonError::into_inner))
    }

    pub fn get(&self, id: &str) -> Result<Arc<Loaded>, PluginError> {
        self.snapshot()
            .plugins
            .get(id)
            .cloned()
            .ok_or(PluginError::NotFound)
    }

    pub fn lines(
        &self,
        query: Option<&str>,
        feature: Option<&str>,
        mode: AgentMode,
        states: States<'_>,
    ) -> Vec<DynamicLine> {
        if feature.is_some_and(|feature| feature != FEATURE) {
            return Vec::new();
        }
        let mut lines = Vec::new();
        for loaded in self.snapshot().plugins.values() {
            let state = states(&loaded.record.id);
            let Ok(manifest) = loaded.manifest() else {
                continue;
            };
            for decl in &manifest.tools {
                let Some(class) = grants::class(decl.class) else {
                    continue;
                };
                if mode != AgentMode::Build && class != Class::Read {
                    continue;
                }
                let key = grants::tool_key(&decl.name, class);
                if loaded.ready(Some(&key), &state).is_err() {
                    continue;
                }
                let Ok(action) = loaded.action(decl, class) else {
                    continue;
                };
                if !matches(query, &action) {
                    continue;
                }
                let Ok(signature) = action.schema.signature() else {
                    continue;
                };
                lines.push(DynamicLine {
                    kind: FindKind::Do,
                    id: action.id,
                    feature: FEATURE.to_owned(),
                    signature,
                    output: "text".to_owned(),
                    class: Some(class),
                    help: if action.help.is_empty() {
                        action.label
                    } else {
                        action.help
                    },
                });
            }
        }
        lines
    }

    pub fn action(&self, id: &str, states: States<'_>) -> Result<DynamicAction, PluginError> {
        let unknown = || PluginError::NoEntry {
            kind: "entry",
            name: id.to_owned(),
        };
        let (name, tool) = id
            .strip_prefix(forge_core::surface::plugins::DYNAMIC_PREFIX)
            .and_then(|rest| rest.split_once('.'))
            .ok_or_else(unknown)?;
        let loaded = self.get(name).map_err(|_| unknown())?;
        let (decl, class) = loaded.tool(tool).map_err(|err| match err {
            PluginError::NoEntry { .. } => unknown(),
            other => other,
        })?;
        loaded.ready(Some(&grants::tool_key(tool, class)), &states(name))?;
        loaded.action(decl, class)
    }

    pub fn class_of(&self, plugin: &PluginId, entry: EntryRef<'_>) -> Result<Class, PluginError> {
        let loaded = self.get(plugin.as_str())?;
        let manifest = loaded.manifest()?;
        let declared = match entry {
            EntryRef::Tool(tool) => loaded.tool(tool)?.0.class,
            EntryRef::Command(command) => {
                manifest
                    .commands
                    .iter()
                    .find(|decl| decl.id == command)
                    .ok_or_else(|| PluginError::NoEntry {
                        kind: "command",
                        name: command.to_owned(),
                    })?
                    .class
            }
            EntryRef::PanelAction { panel, action } => {
                manifest
                    .panels
                    .iter()
                    .find(|decl| decl.id == panel)
                    .ok_or_else(|| PluginError::NoEntry {
                        kind: "panel",
                        name: panel.to_owned(),
                    })?
                    .actions
                    .iter()
                    .find(|decl| decl.id == action)
                    .ok_or_else(|| PluginError::NoEntry {
                        kind: "panel action",
                        name: format!("{panel}.{action}"),
                    })?
                    .class
            }
        };
        grants::class(declared).ok_or_else(admin_refused)
    }
}
