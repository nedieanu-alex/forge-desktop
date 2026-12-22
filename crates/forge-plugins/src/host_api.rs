use std::collections::{HashMap, VecDeque};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

use forge_core::ipc_plugins::PluginId;
use forge_plugin_api::{codes, methods};
use serde_json::{Value, json};
use tokio::time::Instant;

use crate::host::HostSink;
use crate::log::PluginLog;
use crate::peer::{PeerHandler, RpcError};

pub const NOTIFY_PER_MINUTE: usize = 6;
pub const INVALIDATE_EVERY: Duration = Duration::from_secs(1);
pub const LATER_HOST_METHODS: &[&str] = &[
    "host/storage.get",
    "host/storage.set",
    "host/storage.delete",
    "host/fs.read",
    "host/fs.write",
    "host/fs.list",
    "host/net.fetch",
    "host/secret.get",
];
const MAX_TITLE: usize = 80;
const MAX_BODY: usize = 400;
const MAX_LOG: usize = 4096;

#[derive(Default)]
struct Limits {
    notified: VecDeque<Instant>,
    invalidated: HashMap<String, Instant>,
    trailing: HashMap<String, bool>,
}

pub struct HostApi {
    plugin: PluginId,
    sink: Arc<dyn HostSink>,
    log: Option<Arc<PluginLog>>,
    limits: Arc<Mutex<Limits>>,
}

fn text_param(params: &Value, key: &str, max: usize) -> Result<String, RpcError> {
    let text = params
        .get(key)
        .and_then(Value::as_str)
        .ok_or_else(|| RpcError::new(-32602, format!("`{key}` must be a string")))?;
    Ok(text.chars().take(max).collect())
}

impl HostApi {
    pub fn new(plugin: PluginId, sink: Arc<dyn HostSink>, log: Option<Arc<PluginLog>>) -> Self {
        HostApi {
            plugin,
            sink,
            log,
            limits: Arc::new(Mutex::new(Limits::default())),
        }
    }

    pub fn handle(&self, method: &str, params: &Value) -> Result<Value, RpcError> {
        match method {
            methods::HOST_LOG => {
                let level = params
                    .get("level")
                    .and_then(Value::as_str)
                    .unwrap_or("info");
                let level = match level {
                    "error" | "warn" | "info" | "debug" => level,
                    _ => "info",
                };
                let message = text_param(params, "message", MAX_LOG)?;
                if let Some(log) = &self.log {
                    let _ = log.write(level, &message);
                }
                Ok(json!({}))
            }
            methods::HOST_NOTIFY => {
                let title = text_param(params, "title", MAX_TITLE)?;
                let body = text_param(params, "body", MAX_BODY)?;
                {
                    let mut limits = self.limits.lock().unwrap_or_else(PoisonError::into_inner);
                    let now = Instant::now();
                    while limits
                        .notified
                        .front()
                        .is_some_and(|t| now.duration_since(*t) >= Duration::from_secs(60))
                    {
                        limits.notified.pop_front();
                    }
                    if limits.notified.len() >= NOTIFY_PER_MINUTE {
                        return Err(RpcError::new(codes::RATE_LIMITED, "rate_limited"));
                    }
                    limits.notified.push_back(now);
                }
                self.sink.notify(&self.plugin, &title, &body);
                Ok(json!({}))
            }
            methods::HOST_PANEL_INVALIDATE => {
                let panel = text_param(params, "panel", 64)?;
                self.invalidate(panel);
                Ok(json!({}))
            }
            other if LATER_HOST_METHODS.contains(&other) => Err(RpcError::new(
                codes::UNAVAILABLE,
                "unavailable: arrives later",
            )),
            _ => Err(RpcError::new(codes::METHOD_NOT_FOUND, "method not found")),
        }
    }

    fn invalidate(&self, panel: String) {
        let now = Instant::now();
        let mut limits = self.limits.lock().unwrap_or_else(PoisonError::into_inner);
        let last = limits.invalidated.get(&panel).copied();
        match last {
            Some(at) if now.duration_since(at) < INVALIDATE_EVERY => {
                if limits.trailing.get(&panel).copied().unwrap_or(false) {
                    return;
                }
                limits.trailing.insert(panel.clone(), true);
                let fire_at = at + INVALIDATE_EVERY;
                let shared = Arc::clone(&self.limits);
                let sink = Arc::clone(&self.sink);
                let plugin = self.plugin.clone();
                if let Ok(handle) = tokio::runtime::Handle::try_current() {
                    handle.spawn(async move {
                        tokio::time::sleep_until(fire_at).await;
                        {
                            let mut limits = shared.lock().unwrap_or_else(PoisonError::into_inner);
                            limits.trailing.insert(panel.clone(), false);
                            limits.invalidated.insert(panel.clone(), Instant::now());
                        }
                        sink.invalidated(&plugin, &panel);
                    });
                }
            }
            _ => {
                limits.invalidated.insert(panel.clone(), now);
                drop(limits);
                self.sink.invalidated(&self.plugin, &panel);
            }
        }
    }
}

impl PeerHandler for HostApi {
    fn request(&self, method: &str, params: Value) -> Result<Value, RpcError> {
        self.handle(method, &params)
    }

    fn notify(&self, method: &str, params: Value) {
        let _ = self.handle(method, &params);
    }
}
