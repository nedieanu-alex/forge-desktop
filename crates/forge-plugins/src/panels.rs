use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

use forge_core::ipc_plugins::{PanelShown, PluginId, PluginRow};
use forge_plugin_api::{Block, InvokeResult, PanelView, check_view, methods};
use serde_json::{Value, json};

use crate::PluginError;
use crate::host::{HostSink, InvokeTarget};
use crate::supervisor::Supervisor;

pub const RENDER_DEADLINE: Duration = Duration::from_secs(5);
pub const INVOKE_DEADLINE: Duration = Duration::from_secs(60);
pub const MAX_VIEW_BYTES: usize = 1024 * 1024;

type Key = (PluginId, String, Option<PathBuf>);

#[derive(Debug, Default)]
pub struct PanelCache {
    views: Mutex<HashMap<Key, PanelShown>>,
}

impl PanelCache {
    fn lock(&self) -> std::sync::MutexGuard<'_, HashMap<Key, PanelShown>> {
        self.views.lock().unwrap_or_else(PoisonError::into_inner)
    }

    pub fn get(&self, id: &PluginId, panel: &str, root: Option<&Path>) -> Option<PanelShown> {
        self.lock()
            .get(&(id.clone(), panel.to_owned(), root.map(Path::to_path_buf)))
            .cloned()
    }

    pub fn put(&self, root: Option<&Path>, shown: PanelShown) {
        self.lock().insert(
            (
                shown.plugin.clone(),
                shown.panel.clone(),
                root.map(Path::to_path_buf),
            ),
            shown,
        );
    }

    pub fn drop_panel(&self, id: &PluginId, panel: &str) {
        self.lock()
            .retain(|(plugin, name, _), _| !(plugin == id && name == panel));
    }

    pub fn drop_plugin(&self, id: &PluginId) {
        self.lock().retain(|(plugin, _, _), _| plugin != id);
    }
}

pub struct CacheSink {
    pub inner: Arc<dyn HostSink>,
    pub cache: Arc<PanelCache>,
}

impl HostSink for CacheSink {
    fn changed(&self, row: &PluginRow, change: &str, by: &str) {
        self.inner.changed(row, change, by);
    }

    fn invalidated(&self, id: &PluginId, panel: &str) {
        self.cache.drop_panel(id, panel);
        self.inner.invalidated(id, panel);
    }

    fn notify(&self, id: &PluginId, title: &str, body: &str) {
        self.inner.notify(id, title, body);
    }
}

pub async fn render(
    sup: &Supervisor,
    panel: &str,
    declared: &[String],
    project_root: Option<&Path>,
) -> Result<PanelView, PluginError> {
    let mut params = json!({"panel": panel});
    if let Some(root) = project_root {
        params["project_root"] = json!(root);
    }
    let value = sup
        .call(methods::PANEL_RENDER, params, RENDER_DEADLINE)
        .await?;
    let size = value.to_string().len();
    if size > MAX_VIEW_BYTES {
        return Err(PluginError::Undrawable(format!(
            "panel {panel} is larger than {MAX_VIEW_BYTES} bytes"
        )));
    }
    let view: PanelView = serde_json::from_value(value)
        .map_err(|err| PluginError::Undrawable(format!("panel {panel}: {err}")))?;
    check_view(&view).map_err(|err| PluginError::Undrawable(format!("panel {panel}: {err}")))?;
    check_buttons(&view, panel, declared)?;
    Ok(view)
}

fn check_buttons(view: &PanelView, panel: &str, declared: &[String]) -> Result<(), PluginError> {
    for block in &view.blocks {
        let Block::Actions { actions } = block else {
            continue;
        };
        if let Some(button) = actions.iter().find(|b| !declared.contains(&b.action)) {
            return Err(PluginError::Undrawable(format!(
                "panel {panel} shows a button for action {:?} that the manifest does not declare for this panel",
                button.action
            )));
        }
    }
    Ok(())
}

pub async fn invoke(
    sup: &Supervisor,
    target: &InvokeTarget,
    project_root: Option<&Path>,
) -> Result<InvokeResult, PluginError> {
    let mut params = match target {
        InvokeTarget::Command { command } => json!({"target": "command", "command": command}),
        InvokeTarget::PanelAction {
            panel,
            action,
            item,
        } => json!({
            "target": "panel_action",
            "panel": panel,
            "action": action,
            "item": item,
        }),
    };
    if let Some(root) = project_root {
        params["project_root"] = json!(root);
    }
    let value: Value = sup.call(methods::INVOKE, params, INVOKE_DEADLINE).await?;
    serde_json::from_value(value)
        .map_err(|err| PluginError::Unavailable(format!("the plugin answered oddly: {err}")))
}
