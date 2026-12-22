pub mod grants;
pub mod host;
pub mod host_api;
pub mod install;
pub mod log;
pub mod panels;
pub mod peer;
pub mod process;
pub mod registry;
pub mod supervisor;
pub mod tools;
pub mod trust;

pub use host::{CallCx, HostConfig, HostSink, InvokeTarget, PluginHost, ToolText};

use forge_plugin_api::ManifestError;
use forge_store::StoreError;

#[derive(Debug, thiserror::Error)]
pub enum PluginError {
    #[error("no such plugin")]
    NotFound,
    #[error("the plugin has no {kind} `{name}`")]
    NoEntry { kind: &'static str, name: String },
    #[error("the plugin is off")]
    Off,
    #[error("{key} is not granted")]
    NotGranted { key: String },
    #[error("{key} waits for approval of version {version}")]
    Pending { key: String, version: String },
    #[error("the plugin crashed: {message}")]
    Crashed { message: String },
    #[error("{what} did not answer within {secs} s")]
    Timeout { what: String, secs: u32 },
    #[error("unavailable: {0}")]
    Unavailable(String),
    #[error("the panel cannot be drawn: {0}")]
    Undrawable(String),
    #[error("the plugin answered error {code}: {message}")]
    Rpc { code: i64, message: String },
    #[error(transparent)]
    Manifest(#[from] ManifestError),
    #[error("install failed: {0}")]
    Install(String),
    #[error("signature: {0}")]
    Signature(String),
    #[error("stale: the current revision is {current}")]
    Stale { current: u64 },
    #[error(transparent)]
    Store(#[from] StoreError),
    #[error(transparent)]
    Io(#[from] std::io::Error),
}
