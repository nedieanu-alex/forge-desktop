use serde::{Deserialize, Serialize};

use crate::browser::{
    BrowserCall, BrowserError, BrowserInput, BrowserReply, BrowserStep, BrowserTabView,
    BrowserView, Control, ControlCmd, DevicePreset, FrameBytes, HttpUrl, TabId,
};
use crate::{ProjectId, SessionId};

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "admin", rename_all = "snake_case")]
pub enum BrowserAdmin {
    SetEnabled { project: ProjectId, enabled: bool },
    CloseTab { tab: TabId },
    MoveTab { tab: TabId, to: u32 },
    OpenFile { project: ProjectId, path: String },
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "admin_reply", rename_all = "snake_case")]
pub enum BrowserAdminReply {
    Ok,
    Opened { url: String, tab: Option<TabId> },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum HistoryStep {
    Back,
    Forward,
    Reload,
}

/// Viewport pixel size the UI wants screencast frames scaled to.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct ViewportHint {
    pub width: u32,
    pub height: u32,
}

/// One browser request. Agent calls intentionally carry no tab id or session id; the daemon
/// derives both from the turn capability before reaching this request's `AgentCall` arm.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "browser_op", rename_all = "snake_case")]
pub enum BrowserRequest {
    View {
        project: ProjectId,
    },
    Admin(BrowserAdmin),
    AgentCall {
        call: Box<BrowserCall>,
    },
    Control {
        tab: TabId,
        cmd: ControlCmd,
    },
    Input {
        tab: TabId,
        input: BrowserInput,
    },
    Navigate {
        tab: TabId,
        url: HttpUrl,
    },
    History {
        tab: TabId,
        step: HistoryStep,
    },
    /// Change device emulation for one tab as a trusted user action.
    SetDevice {
        tab: TabId,
        preset: DevicePreset,
    },
    OpenUserTab {
        project: ProjectId,
        url: Option<HttpUrl>,
    },
    Subscribe {
        tab: TabId,
        hint: ViewportHint,
    },
    Unsubscribe {
        sub: u64,
    },
    /// Steer the session before its next browser result.
    Steer {
        session: SessionId,
        text: String,
    },
    HostViews,
    ViewFailed {
        tab: TabId,
        message: String,
    },
    Still {
        tab: TabId,
    },
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "browser_r", rename_all = "snake_case")]
pub enum BrowserServiceReply {
    View { view: BrowserView },
    Admin { reply: BrowserAdminReply },
    Call { reply: BrowserReply },
    Control { control: Control },
    Tab { tab: TabId },
    Subscribed { sub: u64 },
    Still { jpeg: FrameBytes },
    Ok,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BrowserResponse {
    pub result: Result<BrowserServiceReply, BrowserError>,
}

/// Browser event payload for the durable hub events. Frames never use this type.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "browser_event", rename_all = "snake_case")]
pub enum BrowserEvent {
    Tab {
        tab: TabId,
        lifecycle: TabLifecycle,
        /// Last known row. It is still present for `Closed` so late clients can label it.
        row: BrowserTabView,
    },
    Control {
        tab: TabId,
        control: Control,
    },
    Step {
        /// Complete step row; steps are small and are the replay source for a reopened window.
        step: BrowserStep,
    },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TabLifecycle {
    Opened,
    Changed,
    Closed,
}
