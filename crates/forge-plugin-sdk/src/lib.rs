mod panel;
mod serve;

use std::fmt;
use std::io;
use std::path::PathBuf;
use std::process::ExitCode;
use std::sync::Arc;

pub use forge_plugin_api::{
    ActionButton, Block, InvokeResult, ListItem, Metric, PanelView, StatusLevel,
};
pub use panel::{Panel, button, list_item};
pub use serde_json;
use serde_json::{Value, json};
pub use serve::{MAX_LINE_BYTES, serve};

use forge_plugin_api::methods;

#[derive(Clone, Default)]
pub struct Cx {
    pub data_dir: PathBuf,
    pub project_root: Option<PathBuf>,
    pub granted: Vec<String>,
    pub read_only: bool,
    link: Option<Arc<serve::Outbox>>,
}

impl fmt::Debug for Cx {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Cx")
            .field("data_dir", &self.data_dir)
            .field("project_root", &self.project_root)
            .field("granted", &self.granted)
            .field("read_only", &self.read_only)
            .finish_non_exhaustive()
    }
}

impl Cx {
    pub(crate) fn linked(link: Arc<serve::Outbox>) -> Self {
        Self {
            link: Some(link),
            ..Self::default()
        }
    }

    pub fn at(data_dir: impl Into<PathBuf>) -> Self {
        Self {
            data_dir: data_dir.into(),
            ..Self::default()
        }
    }

    pub fn with_project_root(mut self, root: impl Into<PathBuf>) -> Self {
        self.project_root = Some(root.into());
        self
    }

    pub fn is_granted(&self, key: &str) -> bool {
        self.granted.iter().any(|g| g == key)
    }

    pub fn log(&self, level: &str, message: &str) {
        self.host(
            methods::HOST_LOG,
            json!({"level": level, "message": message}),
        );
    }

    pub fn notify(&self, title: &str, body: &str) {
        self.host(methods::HOST_NOTIFY, json!({"title": title, "body": body}));
    }

    pub fn invalidate(&self, panel: &str) {
        self.host(methods::HOST_PANEL_INVALIDATE, json!({"panel": panel}));
    }

    fn host(&self, method: &str, params: Value) {
        if let Some(link) = &self.link {
            drop(link.request(method, params));
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ToolInfo {
    pub name: String,
    pub description: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum InvokeTarget {
    Command {
        command: String,
    },
    PanelAction {
        panel: String,
        action: String,
        item: Option<String>,
    },
}

pub trait Plugin {
    fn tools(&self) -> Vec<ToolInfo> {
        Vec::new()
    }

    fn call_tool(&mut self, cx: &Cx, name: &str, arguments: Value) -> Result<String, String> {
        let _ = (cx, arguments);
        Err(format!("this plugin has no tool named {name}"))
    }

    fn render_panel(&mut self, cx: &Cx, panel: &str) -> Result<PanelView, String> {
        let _ = cx;
        Err(format!("this plugin has no panel named {panel}"))
    }

    fn invoke(&mut self, cx: &Cx, target: InvokeTarget) -> Result<InvokeResult, String> {
        let _ = (cx, target);
        Err("this plugin has nothing to run".to_owned())
    }
}

pub fn run<P: Plugin>(plugin: P) -> ExitCode {
    match serve(plugin, io::stdin().lock(), io::stdout()) {
        Ok(()) => ExitCode::SUCCESS,
        Err(_) => ExitCode::FAILURE,
    }
}
