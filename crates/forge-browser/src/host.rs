use std::path::Path;
use std::sync::Arc;

use forge_core::browser::BrowserError;
use tokio::task::JoinHandle;

use crate::attach::{devtools_ws_url, read_devtools_active_port, webview_user_data_dir};
use crate::cdp::{CdpLink, WsCdpLink};

pub(crate) struct Host {
    pub(crate) cdp: Arc<dyn CdpLink>,
    pub(crate) event_task: Option<JoinHandle<()>>,
}

impl Host {
    pub(crate) fn injected(cdp: Arc<dyn CdpLink>) -> Self {
        Host {
            cdp,
            event_task: None,
        }
    }

    pub(crate) async fn attach(profile: &Path) -> Result<Option<Self>, BrowserError> {
        let Some((port, path)) = read_devtools_active_port(&webview_user_data_dir(profile)) else {
            return Ok(None);
        };
        let cdp = WsCdpLink::connect(devtools_ws_url(port, &path))
            .await
            .map_err(|err| BrowserError::Backend(format!("attach to the Forge web view: {err}")))?;
        Ok(Some(Host::injected(Arc::new(cdp))))
    }

    pub(crate) fn closed(&self) -> bool {
        self.cdp.is_closed()
    }
}

impl Drop for Host {
    fn drop(&mut self) {
        if let Some(task) = self.event_task.take() {
            task.abort();
        }
    }
}
