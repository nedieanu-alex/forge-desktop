use forge_core::ipc::{IpcError, IpcErrorCode, Reply};
use forge_core::ipc_settings::{
    SettingSet, SettingSource, SettingValue, SettingsError, SettingsLayer, SettingsReply,
    SettingsView,
};
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{LazyLock, Mutex};

use forge_core::settings::{
    AGENTS_APPEARANCE, NamedList, PATHS_WORK_DIR, PLUGINS_DIR, SETTINGS, START_AT_SIGN_IN,
    SettingClass, SettingKind, SettingSpec, TOOLS_DIR, check_value, keys, resolve, setting,
};
use forge_core::surface::settings::{HUB_CHANGED, HUB_REFUSED};
use forge_core::{NewEvent, ProjectId, SessionId, Topic, now_ms};
use forge_paths::PathsError;
use forge_store::{SettingRow, StoreError};
use serde_json::{Value, json};

use crate::hub::blocking;
use crate::server::{Shared, store_error};
use crate::surface_wire::current_actor;

const APP_LAYER: i64 = 0;
const NAMED_FILE_MAX_BYTES: u64 = 1024 * 1024;
const NAMED_FILES_MAX: usize = 200;
const NAMES_SHOWN: usize = 12;

fn refused(err: SettingsError) -> Reply {
    Reply::Settings {
        reply: SettingsReply::Refused(err),
    }
}

fn people_only(key: &str, why: String) -> Reply {
    refused(SettingsError::PeopleOnly {
        key: key.to_owned(),
        why,
    })
}

fn stored(rows: &[SettingRow], layer: i64, key: &str) -> Option<(Value, u64)> {
    rows.iter()
        .find(|(row_layer, row_key, _, _)| *row_layer == layer && row_key == key)
        .and_then(|(_, _, json, rev)| serde_json::from_str(json).ok().map(|value| (value, *rev)))
}

fn resolved(rows: &[SettingRow], project: ProjectId, spec: &SettingSpec) -> SettingValue {
    let app = stored(rows, APP_LAYER, spec.key);
    let own = (project.0 != APP_LAYER)
        .then(|| stored(rows, project.0, spec.key))
        .flatten();
    let (value, source) = resolve(
        spec,
        app.as_ref().map(|(value, _)| value),
        own.as_ref().map(|(value, _)| value),
    );
    let rev = match source {
        SettingSource::Project => own.map_or(0, |(_, rev)| rev),
        SettingSource::App => app.map_or(0, |(_, rev)| rev),
        SettingSource::Default => 0,
    };
    SettingValue {
        key: spec.key.to_owned(),
        value,
        source,
        security: spec.class == SettingClass::Security,
        live: spec.live,
        rev,
    }
}

pub(crate) fn app_value(s: &dyn forge_store::Store, key: &str) -> Result<Value, StoreError> {
    let Some(spec) = setting(key) else {
        return Ok(Value::Null);
    };
    let rows = s.settings_rows(ProjectId(APP_LAYER))?;
    Ok(resolved(&rows, ProjectId(APP_LAYER), spec).value)
}

pub(crate) async fn value(
    shared: &Shared,
    project: ProjectId,
    key: &'static str,
) -> Result<Option<Value>, StoreError> {
    let Some(spec) = setting(key) else {
        return Ok(None);
    };
    let rows = blocking(&shared.store, move |s| s.settings_rows(project)).await?;
    Ok(Some(resolved(&rows, project, spec).value))
}

async fn project_exists(shared: &Shared, project: ProjectId) -> Result<bool, IpcError> {
    let projects = blocking(&shared.store, |s| s.projects())
        .await
        .map_err(|err| store_error(&err))?;
    Ok(projects.iter().any(|p| p.id == project))
}

fn no_project(project: ProjectId) -> IpcError {
    IpcError {
        code: IpcErrorCode::BadInput,
        message: format!("no project {}", project.0),
    }
}

pub(crate) async fn read(shared: &Shared, project: ProjectId) -> Result<Reply, IpcError> {
    if project.0 != APP_LAYER && !project_exists(shared, project).await? {
        return Err(no_project(project));
    }
    let (rows, rev) = blocking(&shared.store, move |s| {
        Ok((s.settings_rows(project)?, s.settings_rev()?))
    })
    .await
    .map_err(|err| store_error(&err))?;
    let signed_in = shared
        .autostart
        .as_ref()
        .and_then(|os| os.is_enabled().ok());
    let rows = SETTINGS
        .iter()
        .map(|spec| {
            let mut row = resolved(&rows, project, spec);
            if spec.key == START_AT_SIGN_IN
                && let Some(on) = signed_in
            {
                row.value = json!(on);
            }
            row
        })
        .collect();
    Ok(Reply::Settings {
        reply: SettingsReply::View(SettingsView { project, rev, rows }),
    })
}

const REFUSAL_EVENT_GAP_MS: i64 = 10_000;

type RefusalKey = (PathBuf, i64, String);

static REFUSAL_SEEN: LazyLock<Mutex<HashMap<RefusalKey, i64>>> =
    LazyLock::new(|| Mutex::new(HashMap::new()));

fn refusal_due(root: &Path, session: SessionId, key: &str, now: i64) -> bool {
    let Ok(mut seen) = REFUSAL_SEEN.lock() else {
        return false;
    };
    seen.retain(|_, at| now.saturating_sub(*at) < REFUSAL_EVENT_GAP_MS);
    let slot = (root.to_path_buf(), session.0, key.to_owned());
    if seen.contains_key(&slot) {
        return false;
    }
    seen.insert(slot, now);
    true
}

async fn announce_refusal(shared: &Shared, actor: SessionId, key: &str) {
    if !refusal_due(shared.data.root(), actor, key, now_ms()) {
        return;
    }
    let event = NewEvent {
        topic: Topic::daemon(),
        kind: HUB_REFUSED.into(),
        payload: json!({ "key": key, "by": format!("session:{}", actor.0) }),
    };
    if let Err(err) = shared.hub.publish(event).await {
        tracing::warn!(%err, "settings refusal event could not be published");
    }
}

async fn appearance_allowed(shared: &Shared) -> Result<bool, IpcError> {
    let on = value(shared, ProjectId(APP_LAYER), AGENTS_APPEARANCE)
        .await
        .map_err(|err| store_error(&err))?;
    Ok(on.and_then(|on| on.as_bool()).unwrap_or(false))
}

fn json_files(dir: &Path) -> Vec<PathBuf> {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return Vec::new();
    };
    let mut files: Vec<PathBuf> = entries
        .filter_map(Result::ok)
        .map(|entry| entry.path())
        .filter(|path| {
            path.extension().is_some_and(|ext| ext == "json")
                && std::fs::metadata(path)
                    .is_ok_and(|meta| meta.is_file() && meta.len() <= NAMED_FILE_MAX_BYTES)
        })
        .collect();
    files.sort();
    files.truncate(NAMED_FILES_MAX);
    files
}

fn family_names(path: &Path) -> Vec<String> {
    let Some(family) = std::fs::read(path)
        .ok()
        .and_then(|bytes| serde_json::from_slice::<Value>(&bytes).ok())
    else {
        return Vec::new();
    };
    family["themes"]
        .as_array()
        .map(|themes| {
            themes
                .iter()
                .filter_map(|theme| theme["name"].as_str().map(str::to_owned))
                .collect()
        })
        .unwrap_or_default()
}

fn has_name(dir: &Path, sets: bool, name: &str) -> bool {
    named_files(dir, sets)
        .iter()
        .any(|path| family_names(path).iter().any(|known| known == name))
}

fn names_in(dir: &Path, sets: bool) -> Vec<String> {
    let files = named_files(dir, sets);
    files.iter().flat_map(|path| family_names(path)).collect()
}

fn named_files(dir: &Path, sets: bool) -> Vec<PathBuf> {
    let mut files = json_files(dir);
    if sets && let Ok(entries) = std::fs::read_dir(dir) {
        let mut subdirs: Vec<PathBuf> = entries
            .filter_map(Result::ok)
            .map(|entry| entry.path())
            .filter(|path| path.is_dir())
            .collect();
        subdirs.sort();
        for sub in subdirs.into_iter().take(NAMED_FILES_MAX) {
            files.extend(json_files(&sub));
        }
    }
    files.truncate(NAMED_FILES_MAX);
    files
}

fn internal(message: String) -> IpcError {
    IpcError {
        code: IpcErrorCode::Internal,
        message,
    }
}

async fn scan(dir: Result<PathBuf, PathsError>, sets: bool) -> Result<Vec<String>, IpcError> {
    let dir = dir.map_err(|err| internal(err.to_string()))?;
    tokio::task::spawn_blocking(move || names_in(&dir, sets))
        .await
        .map_err(|err| internal(err.to_string()))
}

async fn scan_has(
    dir: Result<PathBuf, PathsError>,
    sets: bool,
    name: String,
) -> Result<bool, IpcError> {
    let dir = dir.map_err(|err| internal(err.to_string()))?;
    tokio::task::spawn_blocking(move || has_name(&dir, sets, &name))
        .await
        .map_err(|err| internal(err.to_string()))
}

async fn is_installed(shared: &Shared, list: NamedList, name: &str) -> Result<bool, IpcError> {
    if list != NamedList::Pairs && list.builtins().contains(&name) {
        return Ok(true);
    }
    match list {
        NamedList::Themes => scan_has(shared.data.themes_dir(), false, name.to_owned()).await,
        NamedList::IconThemes => {
            scan_has(shared.data.icon_themes_dir(), true, name.to_owned()).await
        }
        NamedList::Pairs => Ok(installed(shared, list).await?.iter().any(|n| n == name)),
    }
}

async fn installed(shared: &Shared, list: NamedList) -> Result<Vec<String>, IpcError> {
    let mut names: Vec<String> = list.builtins().iter().map(|n| (*n).to_owned()).collect();
    let found = match list {
        NamedList::Themes => scan(shared.data.themes_dir(), false).await?,
        NamedList::IconThemes => scan(shared.data.icon_themes_dir(), true).await?,
        NamedList::Pairs => {
            let (removed, saved): (Vec<String>, Vec<String>) =
                blocking(&shared.store, |s| s.hydra_pairs())
                    .await
                    .map_err(|err| store_error(&err))?
                    .into_iter()
                    .map(|pair| pair.id)
                    .partition(|id| names.contains(id));
            names.retain(|name| !removed.contains(name));
            saved
        }
    };
    for name in found {
        if !names.contains(&name) {
            names.push(name);
        }
    }
    Ok(names)
}

#[cfg(windows)]
fn on_kept_free_drive(path: &Path) -> bool {
    use std::path::{Component, Prefix};
    match path.components().next() {
        Some(Component::Prefix(prefix)) => match prefix.kind() {
            Prefix::Disk(letter) | Prefix::VerbatimDisk(letter) => {
                letter.eq_ignore_ascii_case(&b'C')
            }
            Prefix::Verbatim(_)
            | Prefix::VerbatimUNC(_, _)
            | Prefix::DeviceNS(_)
            | Prefix::UNC(_, _) => false,
        },
        Some(_) | None => false,
    }
}

#[cfg(not(windows))]
fn on_kept_free_drive(_path: &Path) -> bool {
    false
}

async fn value_refusal(
    shared: &Shared,
    spec: &SettingSpec,
    value: &Value,
) -> Result<Option<SettingsError>, IpcError> {
    let wrong = |expected: String| {
        Some(SettingsError::WrongKind {
            key: spec.key.to_owned(),
            expected,
        })
    };
    if let SettingKind::Named { list, .. } = spec.kind {
        let name = value.as_str().unwrap_or_default();
        if is_installed(shared, list, name).await? {
            return Ok(None);
        }
        let names = installed(shared, list).await?;
        let mut shown: Vec<&str> = names.iter().take(NAMES_SHOWN).map(String::as_str).collect();
        if names.len() > NAMES_SHOWN {
            shown.push("…");
        }
        return Ok(wrong(format!(
            "the name of an installed {}: {} (`text`)",
            list.what(),
            shown.join(", ")
        )));
    }
    if spec.key == PATHS_WORK_DIR || spec.key == TOOLS_DIR || spec.key == PLUGINS_DIR {
        let path = Path::new(value.as_str().unwrap_or_default());
        if !path.is_absolute() {
            return Ok(wrong("a full path to a folder (`text`)".to_owned()));
        }
        if on_kept_free_drive(path) {
            return Ok(wrong(
                "a full path to a folder that is not on C: (C: is kept free) (`text`)".to_owned(),
            ));
        }
    }
    Ok(None)
}

async fn agent_refusal(
    shared: &Shared,
    actor: SessionId,
    spec: &SettingSpec,
    set: &SettingSet,
) -> Result<Option<Reply>, IpcError> {
    if spec.class == SettingClass::Security {
        return Ok(Some(people_only(
            spec.key,
            format!(
                "{} is a security setting; only people can change it",
                spec.key
            ),
        )));
    }
    if set.layer == SettingsLayer::App {
        if !spec.agent_app {
            let why = if spec.project_layer {
                "the app layer is people-only; set it for this project (layer project)".to_owned()
            } else {
                format!("{} is an app setting; only people can change it", spec.key)
            };
            return Ok(Some(people_only(spec.key, why)));
        }
        if !appearance_allowed(shared).await? {
            announce_refusal(shared, actor, spec.key).await;
            return Ok(Some(people_only(
                spec.key,
                format!(
                    "{} is an app setting; agents may change appearance only when the user turns on \"Agents may change appearance when I ask\" ({AGENTS_APPEARANCE})",
                    spec.key
                ),
            )));
        }
        return Ok(None);
    }
    let row = blocking(&shared.store, move |s| s.session_row(actor))
        .await
        .map_err(|err| store_error(&err))?;
    if row.session.project != set.project {
        return Ok(Some(people_only(
            spec.key,
            "agents change settings only in their own project".to_owned(),
        )));
    }
    Ok(None)
}

pub(crate) async fn set(shared: &Shared, set: SettingSet) -> Result<Reply, IpcError> {
    let Some(spec) = setting(&set.key) else {
        return Ok(refused(SettingsError::UnknownKey {
            key: set.key,
            known: keys().into_iter().map(str::to_owned).collect(),
        }));
    };
    let actor = current_actor();
    if let Some(actor) = actor
        && let Some(refusal) = agent_refusal(shared, actor, spec, &set).await?
    {
        return Ok(refusal);
    }
    let layer_ok = match set.layer {
        SettingsLayer::App => spec.app_layer,
        SettingsLayer::Project => spec.project_layer,
    };
    if !layer_ok {
        return Ok(refused(SettingsError::LayerNotAllowed {
            key: spec.key.to_owned(),
        }));
    }
    let layer = match set.layer {
        SettingsLayer::App => APP_LAYER,
        SettingsLayer::Project => {
            if set.project.0 == APP_LAYER || !project_exists(shared, set.project).await? {
                return Err(no_project(set.project));
            }
            set.project.0
        }
    };
    if let Some(value) = &set.value
        && let Err(expected) = check_value(spec, value)
    {
        return Ok(refused(SettingsError::WrongKind {
            key: spec.key.to_owned(),
            expected,
        }));
    }
    if let Some(value) = &set.value
        && let Some(refusal) = value_refusal(shared, spec, value).await?
    {
        return Ok(refused(refusal));
    }
    if spec.key == START_AT_SIGN_IN
        && layer == APP_LAYER
        && let Some(os) = shared.autostart.clone()
    {
        let on = set.value.as_ref().and_then(Value::as_bool) == Some(true);
        let applied = tokio::task::spawn_blocking(move || os.set(on))
            .await
            .map_err(|err| internal(err.to_string()))?;
        if let Err(err) = applied {
            return Err(internal(format!(
                "could not change the start-at-sign-in entry of this account: {err}; next: leave the switch as it is, or add or remove the Forge entry in Windows Settings > Apps > Startup (macOS: System Settings > General > Login Items) yourself"
            )));
        }
    }
    let json = set.value.as_ref().map(Value::to_string);
    let by = actor.map_or_else(|| "user".to_owned(), |s| format!("session:{}", s.0));
    let changed_by = by.clone();
    let key = spec.key;
    let seen = set.rev;
    let project = set.project;
    let written = blocking(&shared.store, move |s| {
        let current = s.setting_rev(layer, key)?;
        if seen.is_some_and(|seen| current > seen) {
            return Ok(Err(s.settings_rev()?));
        }
        let expected = seen.map(|_| current);
        match s.put_setting(layer, key, json.as_deref(), expected, &by, now_ms())? {
            Ok(done) => Ok(Ok(done)),
            Err(_) => Ok(Err(s.settings_rev()?)),
        }
    })
    .await
    .map_err(|err| store_error(&err))?;
    let (old, rev) = match written {
        Ok(done) => done,
        Err(current) => return Ok(refused(SettingsError::Stale { current })),
    };
    let old: Option<Value> = old.and_then(|old| serde_json::from_str(&old).ok());
    let mut payload = json!({
        "key": key,
        "rev": rev,
        "previous": old,
        "value": set.value,
        "by": changed_by,
    });
    let topic = match set.layer {
        SettingsLayer::App => Topic::daemon(),
        SettingsLayer::Project => {
            payload["project"] = json!(project);
            Topic::project(project)
        }
    };
    let event = NewEvent {
        topic,
        kind: HUB_CHANGED.into(),
        payload,
    };
    if let Err(err) = shared.hub.publish(event).await {
        tracing::warn!(%err, "settings change event could not be published");
    }
    if key == forge_core::settings::CRASH_KEEP && layer == APP_LAYER {
        crate::crash_view::sync_keep(shared).await;
    }
    Ok(Reply::Settings {
        reply: SettingsReply::Set {
            key: key.to_owned(),
            old,
            new: set.value,
            rev,
        },
    })
}
