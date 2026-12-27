use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use base64::Engine;
use forge_core::browser::{
    Assertion, BrowserAccess, BrowserCall, BrowserError, BrowserInput, BrowserPhase, BrowserPush,
    BrowserReply, BrowserTabView, BrowserView, Control, ControlCmd, DevicePreset, HttpUrl, Ref,
    StepOutcome, TabId, TabOwner, describe,
};
use forge_core::ipc_browser::{BrowserAdmin, BrowserAdminReply, HistoryStep, ViewportHint};
use forge_core::surface::fence::fence_untrusted;
use forge_core::{ProjectId, SessionId, now_ms};
use futures_util::StreamExt;
use serde_json::json;
use tokio::sync::{mpsc, watch};

use crate::capture::{AX_MAX, CAPTURE_SCRIPT, CAPTURE_WORLD, PNG_MAX, PageCapture, PageRaw, cut};
use crate::cdp::{CdpEvent, CdpLink, CdpSession};
use crate::host::Host;
use crate::policy;
use crate::redact::SecretTap;
use crate::signin::SignIns;
use crate::steps::StepLog;
use crate::tab::{Subscriber, TabHandle, frame_push, lock};
use crate::views::{self, ViewHost};

pub const BROWSER_OFF: &str = "the browser is turned off for this project and only the user can turn it on; tell them what you needed it for";
pub const PAUSED_BUDGET: Duration = Duration::from_secs(45);
pub const CALL_BUDGET: Duration = Duration::from_secs(50);
const NOT_STARTED: &str = "the browser was busy for too long, so this call was not started; call again, one browser call at a time";
const NOT_FINISHED: &str = "the call took too long and was stopped; part of it may have happened, so check with browser_snapshot before you repeat it";
const SETTLE_QUIET: Duration = Duration::from_millis(500);
const IDLE_TIMEOUT: Duration = Duration::from_secs(5 * 60);
const VIEW_STEPS: usize = 200;
const SUB_EVENTS_CAP: usize = 256;
const VIEW_WAIT: Duration = Duration::from_secs(20);
const VIEW_POLL_FIRST: Duration = Duration::from_millis(5);
const VIEW_POLL: Duration = Duration::from_millis(50);
const USER_CLOSED_TAB: &str =
    "The user closed your browser tab. Open a new one with browser_navigate.";
const AGENT_CLOSED_TAB: &str =
    "Your browser tab was closed by browser_close. Open a new one with browser_navigate.";
const SESSION_ENDED: &str = "This session was deleted, and its browser tab with it.";
const TURN_ENDED: &str =
    "The turn ended, so its browser tab was closed. Open a new one with browser_navigate.";
const RESTING_TABS: usize = 3;

pub fn view_poll_delay(attempt: u32) -> Duration {
    VIEW_POLL_FIRST
        .saturating_mul(1_u32.checked_shl(attempt).unwrap_or(u32::MAX))
        .min(VIEW_POLL)
}

/// Who invokes a browser action. The daemon mints this from the turn capability; agent calls
/// never carry a tab id.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Caller {
    /// One agent session and its access level.
    Agent {
        session: SessionId,
        access: BrowserAccess,
    },
}

/// Service configuration. Test constructors can shorten the time budgets.
#[derive(Debug, Clone)]
pub struct BrowserServiceConfig {
    pub project: ProjectId,
    pub project_root: PathBuf,
    /// How long an agent call waits while paused or user-controlled.
    pub pause_budget: Duration,
    pub call_budget: Duration,
    /// Quiet period after mutating actions.
    pub settle_quiet: Duration,
    /// How long an empty host stays alive.
    pub idle_timeout: Duration,
    /// First tab id minus one. The daemon uses project-spaced bases so tab ids are unique
    /// across per-project services; direct service tests keep the zero default.
    pub tab_base: u64,
    pub view_host: Arc<dyn ViewHost>,
}

impl BrowserServiceConfig {
    pub fn new(
        project: ProjectId,
        project_root: impl Into<PathBuf>,
        view_host: Arc<dyn ViewHost>,
    ) -> Self {
        BrowserServiceConfig {
            project,
            project_root: project_root.into(),
            pause_budget: PAUSED_BUDGET,
            call_budget: CALL_BUDGET,
            settle_quiet: SETTLE_QUIET,
            idle_timeout: IDLE_TIMEOUT,
            tab_base: 0,
            view_host,
        }
    }

    pub fn with_view_host(mut self, host: Arc<dyn ViewHost>) -> Self {
        self.view_host = host;
        self
    }

    pub fn with_pause_budget(mut self, budget: Duration) -> Self {
        self.pause_budget = budget;
        self
    }

    pub fn with_call_budget(mut self, budget: Duration) -> Self {
        self.call_budget = budget;
        self
    }

    pub fn with_settle_quiet(mut self, quiet: Duration) -> Self {
        self.settle_quiet = quiet;
        self
    }

    pub fn with_idle_timeout(mut self, timeout: Duration) -> Self {
        self.idle_timeout = timeout;
        self
    }

    /// Set the tab id base. Production wiring uses this to keep ids globally unique.
    pub fn with_tab_base(mut self, base: u64) -> Self {
        self.tab_base = base;
        self
    }
}

struct ServiceState {
    view_hosts: HashMap<PathBuf, Host>,
    pending_views: HashSet<TabId>,
    view_failures: HashMap<TabId, String>,
    injected_cdp: Option<Arc<dyn CdpLink>>,
    ended_sessions: HashSet<SessionId>,
    user_closed: HashSet<SessionId>,
    revoked: HashSet<SessionId>,
    resting: Vec<SessionId>,
    tabs: HashMap<TabId, Arc<TabHandle>>,
    order: Vec<TabId>,
    next_tab: u64,
    next_subscriber: u64,
    steps: StepLog,
    pending_steer: HashMap<SessionId, Vec<String>>,
    enabled: bool,
    shutdown: bool,
    empty_since: Option<Instant>,
}

impl ServiceState {
    fn agent_tab(&self, session: SessionId) -> Option<TabId> {
        self.tabs
            .values()
            .find(|tab| matches!(tab.owner, TabOwner::Agent { session: owner } if owner == session))
            .map(|tab| tab.id)
    }

    fn in_use(&self, tab: TabId) -> bool {
        self.tabs.get(&tab).is_some_and(|tab| {
            let state = lock(&tab.state);
            state.control == Control::User || !state.subscribers.is_empty()
        })
    }

    fn tab_order(&mut self) -> &[TabId] {
        let tabs = &self.tabs;
        self.order.retain(|id| tabs.contains_key(id));
        let mut missing: Vec<TabId> = tabs
            .keys()
            .copied()
            .filter(|id| !self.order.contains(id))
            .collect();
        missing.sort();
        self.order.extend(missing);
        &self.order
    }

    fn new(injected_cdp: Option<Arc<dyn CdpLink>>, tab_base: u64) -> Self {
        ServiceState {
            view_hosts: HashMap::new(),
            pending_views: HashSet::new(),
            view_failures: HashMap::new(),
            injected_cdp,
            ended_sessions: HashSet::new(),
            user_closed: HashSet::new(),
            revoked: HashSet::new(),
            resting: Vec::new(),
            tabs: HashMap::new(),
            order: Vec::new(),
            next_tab: tab_base.saturating_add(1),
            next_subscriber: 1,
            steps: StepLog::default(),
            pending_steer: HashMap::new(),
            enabled: true,
            shutdown: false,
            empty_since: None,
        }
    }
}

pub(crate) struct ServiceInner {
    config: BrowserServiceConfig,
    signins: Arc<dyn SignIns>,
    state: Mutex<ServiceState>,
    host_start_lock: tokio::sync::Mutex<()>,
    tab_create_lock: tokio::sync::Mutex<()>,
    view_create_lock: tokio::sync::Mutex<()>,
}

#[derive(Clone)]
pub struct BrowserService {
    inner: Arc<ServiceInner>,
}

impl BrowserService {
    pub fn new(config: BrowserServiceConfig, signins: Arc<dyn SignIns>) -> Self {
        Self::build(config, signins, None)
    }

    pub fn with_cdp(
        config: BrowserServiceConfig,
        cdp: Arc<dyn CdpLink>,
        signins: Arc<dyn SignIns>,
    ) -> Self {
        Self::build(config, signins, Some(cdp))
    }

    fn build(
        config: BrowserServiceConfig,
        signins: Arc<dyn SignIns>,
        injected_cdp: Option<Arc<dyn CdpLink>>,
    ) -> Self {
        let tab_base = config.tab_base;
        let inner = Arc::new(ServiceInner {
            config,
            signins,
            state: Mutex::new(ServiceState::new(injected_cdp, tab_base)),
            host_start_lock: tokio::sync::Mutex::new(()),
            tab_create_lock: tokio::sync::Mutex::new(()),
            view_create_lock: tokio::sync::Mutex::new(()),
        });
        spawn_idle_watcher(&inner);
        BrowserService { inner }
    }

    pub fn view(&self) -> BrowserView {
        let mut state = lock(&self.inner.state);
        let order = state.tab_order().to_vec();
        let phase = if state.tabs.is_empty() {
            BrowserPhase::Ready
        } else {
            BrowserPhase::Running {
                tabs: u32::try_from(state.tabs.len()).unwrap_or(u32::MAX),
            }
        };
        let mut tabs = state
            .tabs
            .values()
            .map(|tab| {
                let tab_state = lock(&tab.state);
                BrowserTabView {
                    id: tab.id,
                    owner: tab.owner,
                    url: tab_state.url.clone(),
                    title: tab_state.title.clone(),
                    control: tab_state.control,
                    device: tab_state.device,
                }
            })
            .collect::<Vec<_>>();
        tabs.sort_by_key(|tab| order.iter().position(|id| *id == tab.id));
        BrowserView {
            phase,
            tabs,
            steps: state.steps.tail(VIEW_STEPS),
        }
    }

    pub fn move_tab(&self, tab: TabId, to: u32) -> Result<(), BrowserError> {
        let mut state = lock(&self.inner.state);
        let mut order = state.tab_order().to_vec();
        let Some(from) = order.iter().position(|id| *id == tab) else {
            return Err(BrowserError::Refused(format!(
                "browser tab {} not found; list the tabs with browser.tabs",
                tab.0
            )));
        };
        let to = to as usize;
        if to >= order.len() {
            return Err(BrowserError::Refused(format!(
                "position {to} is out of range; valid positions are 0 to {} ({} tabs)",
                order.len() - 1,
                order.len()
            )));
        }
        let moved = order.remove(from);
        order.insert(to, moved);
        state.order = order;
        Ok(())
    }

    pub async fn admin(&self, admin: BrowserAdmin) -> Result<BrowserAdminReply, BrowserError> {
        match admin {
            BrowserAdmin::SetEnabled { project, enabled } => {
                self.inner.check_project(project)?;
                lock(&self.inner.state).enabled = enabled;
                Ok(BrowserAdminReply::Ok)
            }
            BrowserAdmin::CloseTab { tab } => {
                self.close_tab(tab).await?;
                Ok(BrowserAdminReply::Ok)
            }
            BrowserAdmin::MoveTab { tab, to } => {
                self.move_tab(tab, to)?;
                Ok(BrowserAdminReply::Ok)
            }
            BrowserAdmin::OpenFile { .. } => Err(BrowserError::Refused(
                "project files are opened by the daemon".into(),
            )),
        }
    }

    pub async fn open_user_tab(
        &self,
        project: ProjectId,
        url: Option<HttpUrl>,
    ) -> Result<TabId, BrowserError> {
        self.inner.check_project(project)?;
        self.inner.check_running()?;
        if let Some(url) = &url
            && !policy::top_level_url_allowed(url)
        {
            return Err(BrowserError::Refused(
                "browser URLs must be http or https".into(),
            ));
        }
        self.inner.prune_closed_views();
        let host = self.inner.config.view_host.clone();
        let tab = self
            .inner
            .create_view_tab(host.as_ref(), TabOwner::User, url)
            .await?;
        Ok(tab.id)
    }

    /// Navigate one user-controlled tab. This is a trusted local user action, not an agent call.
    pub async fn navigate_user_tab(&self, tab_id: TabId, url: HttpUrl) -> Result<(), BrowserError> {
        self.inner.check_running()?;
        if !policy::top_level_url_allowed(&url) {
            return Err(BrowserError::Refused(
                "browser URLs must be http or https".into(),
            ));
        }
        let tab = self.inner.tab(tab_id)?;
        let _action = tab.action_lock.lock().await;
        if lock(&tab.state).control != Control::User {
            return Err(BrowserError::Refused(
                "browser navigation is accepted only while the user controls the tab".into(),
            ));
        }
        self.inner
            .perform_call(&tab, BrowserCall::Navigate { url: url.clone() })
            .await?;
        self.inner.record_user_step(
            tab_id,
            "browser_navigate",
            format!(
                "Navigate to {}",
                forge_core::browser::strip_url_query_and_fragment(url.as_str())
            ),
        );
        Ok(())
    }

    pub async fn history(&self, tab_id: TabId, step: HistoryStep) -> Result<(), BrowserError> {
        self.inner.check_running()?;
        let tab = self.inner.tab(tab_id)?;
        let _action = tab.action_lock.lock().await;
        if lock(&tab.state).control != Control::User {
            return Err(BrowserError::Refused(
                "browser history is accepted only while the user controls the tab".into(),
            ));
        }
        let cdp = tab.cdp.as_ref();
        let quiet = self.inner.config.settle_quiet;
        let (tool, what) = match step {
            HistoryStep::Back => (
                "browser_back",
                crate::actions::back(cdp, &tab.cdp_session, quiet).await?,
            ),
            HistoryStep::Forward => (
                "browser_forward",
                crate::actions::forward(cdp, &tab.cdp_session, quiet).await?,
            ),
            HistoryStep::Reload => (
                "browser_reload",
                crate::actions::reload(cdp, &tab.cdp_session, quiet).await?,
            ),
        };
        ServiceInner::invalidate_refs(&tab);
        self.inner.record_user_step(tab_id, tool, what);
        Ok(())
    }

    pub async fn end_session(&self, session: SessionId) {
        let tab = lock(&self.inner.state)
            .tabs
            .values()
            .find(|tab| matches!(tab.owner, TabOwner::Agent { session: owner } if owner == session))
            .map(|tab| tab.id);
        if let Some(tab) = tab {
            let _ = self.inner.remove_tab(tab, SESSION_ENDED);
        }
        {
            let mut state = lock(&self.inner.state);
            state.user_closed.remove(&session);
            state.revoked.remove(&session);
        }
        let profile = views::agent_profile_dir(&self.inner.config.project_root, session);
        if profile.exists() {
            lock(&self.inner.state).ended_sessions.insert(session);
            self.inner.remove_ended_profiles();
        }
    }

    /// `stays`: a chat's page stays open for the person, up to `RESTING_TABS` of them; a
    /// head's page closes.
    pub fn end_turn(&self, session: SessionId, stays: bool) {
        let done: Vec<TabId> = {
            let mut state = lock(&self.inner.state);
            state.user_closed.remove(&session);
            let ending = (!stays).then(|| state.agent_tab(session)).flatten();
            let ending = ending.filter(|tab| !state.in_use(*tab));
            if !state.resting.contains(&session) {
                state.resting.push(session);
            }
            let mut open: Vec<(SessionId, TabId)> = state
                .resting
                .iter()
                .filter_map(|session| Some((*session, state.agent_tab(*session)?)))
                .collect();
            state.resting = open.iter().map(|(session, _)| *session).collect();
            open.retain(|(_, tab)| !state.in_use(*tab) && Some(*tab) != ending);
            let over = open.len().saturating_sub(RESTING_TABS);
            let oldest = open.into_iter().take(over).map(|(_, tab)| tab);
            oldest.chain(ending).collect()
        };
        for tab in done {
            let _ = self.inner.remove_tab(tab, TURN_ENDED);
        }
    }

    pub async fn set_device(
        &self,
        tab_id: TabId,
        preset: DevicePreset,
    ) -> Result<(), BrowserError> {
        self.inner.check_running()?;
        let tab = self.inner.tab(tab_id)?;
        let _action = tab.action_lock.lock().await;
        self.inner
            .perform_call(&tab, BrowserCall::SetDevice { preset })
            .await?;
        self.inner.record_user_step(
            tab_id,
            "browser_set_device",
            format!("Switch to {preset:?}"),
        );
        Ok(())
    }

    /// Apply one user control command. The transition table is the pure `Control` domain type.
    pub fn control(&self, tab_id: TabId, cmd: ControlCmd) -> Result<Control, BrowserError> {
        let tab = self.inner.tab(tab_id)?;
        let next = {
            let mut state = lock(&tab.state);
            let next = state
                .control
                .apply(cmd)
                .map_err(|err| BrowserError::Refused(err.to_string()))?;
            state.control = next;
            if matches!(next, Control::User | Control::Stopped) {
                state.refs.invalidate();
                state.snapshot_targets.clear();
                state.user_drove = next == Control::User;
            }
            next
        };
        tab.control_notify.notify_one();
        ServiceInner::broadcast(&tab, tab.page_snapshot());
        self.inner.record_user_step(
            tab_id,
            "browser_control",
            format!("Browser control {cmd:?}"),
        );
        Ok(next)
    }

    /// Forward user input. Refused unless the user currently owns the tab.
    pub async fn input(&self, tab_id: TabId, input: BrowserInput) -> Result<(), BrowserError> {
        self.inner.check_running()?;
        let tab = self.inner.tab(tab_id)?;
        let (control, touch) = {
            let state = lock(&tab.state);
            (state.control, state.device.spec().touch)
        };
        if control != Control::User {
            return Err(BrowserError::Refused(
                "browser input is accepted only while the user controls the tab".into(),
            ));
        }
        crate::actions::forward_input(tab.cdp.as_ref(), &tab.cdp_session, input, touch).await?;
        tab.invalidate_refs_after_user_drive();
        Ok(())
    }

    /// Queue trusted user text for the session's next browser result.
    pub fn steer(&self, session: SessionId, text: String) {
        let mut state = lock(&self.inner.state);
        let tab = state
            .tabs
            .values()
            .find(|tab| matches!(tab.owner, TabOwner::Agent { session: owner } if owner == session))
            .cloned();
        let steer_tab = if let Some(tab) = tab {
            {
                let mut tab_state = lock(&tab.state);
                tab_state.steer.push_back(text.clone());
                tab_state.steer_read_at = None;
            }
            state.steps.record(
                session,
                tab.id,
                "browser_steer",
                "Steer the agent",
                StepOutcome::User,
            );
            Some(tab)
        } else {
            state.pending_steer.entry(session).or_default().push(text);
            state.steps.record(
                session,
                TabId(0),
                "browser_steer",
                "Steer the agent",
                StepOutcome::User,
            );
            None
        };
        drop(state);
        if let Some(tab) = steer_tab {
            ServiceInner::broadcast(&tab, BrowserPush::Steer { read_at: None });
        }
    }

    pub async fn close_tab(&self, tab_id: TabId) -> Result<(), BrowserError> {
        let tab = self.inner.remove_tab(tab_id, USER_CLOSED_TAB)?;
        if let TabOwner::Agent { session } = tab.owner {
            lock(&self.inner.state).user_closed.insert(session);
        }
        Ok(())
    }

    pub async fn shutdown(&self) -> Result<(), BrowserError> {
        let view_hosts = {
            let mut state = lock(&self.inner.state);
            state.shutdown = true;
            std::mem::take(&mut state.view_hosts)
        };
        drop(view_hosts);
        Ok(())
    }

    pub async fn subscribe(
        &self,
        tab_id: TabId,
        hint: ViewportHint,
    ) -> Result<BrowserSub, BrowserError> {
        self.inner.check_running()?;
        let tab = self.inner.tab(tab_id)?;
        let (id, snapshot, events_rx, frames_rx) = {
            let mut service_state = lock(&self.inner.state);
            let id = service_state.next_subscriber;
            service_state.next_subscriber = service_state.next_subscriber.saturating_add(1);
            let mut tab_state = lock(&tab.state);
            tab_state.viewport = hint;
            let initial_frame = tab_state.latest_frame.clone();
            let (events_tx, events_rx) = mpsc::channel(SUB_EVENTS_CAP);
            let (frames_tx, frames_rx) = watch::channel(initial_frame);
            tab_state.subscribers.insert(
                id,
                Subscriber {
                    events: events_tx,
                    frames: frames_tx,
                },
            );
            (id, tab_state.page_push(), events_rx, frames_rx)
        };
        Ok(BrowserSub {
            snapshot,
            events: events_rx,
            frames: frames_rx,
            inner: self.inner.clone(),
            tab: tab_id,
            id,
        })
    }

    pub async fn start_recording(&self, tab_id: TabId) -> Result<(), BrowserError> {
        let tab = self.inner.tab(tab_id)?;
        let recorder = crate::record::Recorder::start(&self.inner.config.project_root, tab_id)
            .map_err(|err| BrowserError::Backend(format!("start recording: {err}")))?;
        lock(&tab.state).recording = Some(recorder);
        self.inner.ensure_screencast_for_recording(&tab).await
    }

    /// Stop recording and write `steps.json`.
    pub async fn stop_recording(&self, tab_id: TabId) -> Result<PathBuf, BrowserError> {
        let tab = self.inner.tab(tab_id)?;
        let recorder = lock(&tab.state)
            .recording
            .take()
            .ok_or_else(|| BrowserError::Refused("browser tab is not recording".into()))?;
        let steps = lock(&self.inner.state).steps.tail(usize::MAX);
        let dir = recorder
            .finish(&steps)
            .map_err(|err| BrowserError::Backend(format!("finish recording: {err}")))?;
        self.inner.stop_screencast(&tab).await;
        Ok(dir)
    }

    pub async fn call(&self, who: Caller, call: BrowserCall) -> Result<BrowserReply, BrowserError> {
        let finish_by = Instant::now() + self.inner.config.call_budget;
        self.inner.check_running()?;
        let Caller::Agent { session, access } = who;
        if call == BrowserCall::Close && access.allows(&call) {
            return Ok(self.inner.close_agent_tab(session));
        }
        if !self.inner.config.view_host.attached() {
            return Err(BrowserError::NoWindow);
        }
        if !lock(&self.inner.state).enabled {
            return Err(BrowserError::Refused(BROWSER_OFF.into()));
        }
        if !access.allows(&call) {
            return Err(BrowserError::Refused(access.refusal().into()));
        }
        self.inner.check_reopen(session, &call)?;
        let tab = self.inner.ensure_agent_tab(session).await?;
        let _action = tab.action_lock.lock().await;
        let (tool, what) = describe(&call);
        let work = async {
            self.inner.wait_for_agent_control(&tab, finish_by).await?;
            if Instant::now() >= finish_by {
                return Err(BrowserError::Refused(NOT_STARTED.into()));
            }
            let work = self.inner.perform_call(&tab, call);
            let done = tokio::time::timeout_at(finish_by.into(), work).await;
            let touch = lock(&tab.state).device.spec().touch;
            crate::actions::release_held(tab.cdp.as_ref(), &tab.cdp_session, &tab.held, touch)
                .await;
            done.unwrap_or_else(|_| {
                ServiceInner::invalidate_refs(&tab);
                Err(BrowserError::Refused(NOT_FINISHED.into()))
            })
        };
        let result = tokio::select! {
            biased;
            why = tab.closed() => Err(BrowserError::Refused(why.into())),
            result = work => result,
        };
        let outcome = if result.is_ok() {
            StepOutcome::Ok
        } else {
            StepOutcome::Failed
        };
        {
            let mut state = lock(&self.inner.state);
            state.steps.record(session, tab.id, tool, what, outcome);
        }
        result.map(|reply| self.inner.finish_reply(&tab, reply))
    }

    pub fn capture_ready(&self) -> Result<(), BrowserError> {
        self.inner.check_running()?;
        if !self.inner.config.view_host.attached() {
            return Err(BrowserError::NoWindow);
        }
        if !lock(&self.inner.state).enabled {
            return Err(BrowserError::Refused(BROWSER_OFF.into()));
        }
        Ok(())
    }

    pub async fn capture_page(
        &self,
        who: Caller,
        url: HttpUrl,
        device: Option<DevicePreset>,
    ) -> Result<PageCapture, BrowserError> {
        self.capture_ready()?;
        let Caller::Agent { session, access } = who;
        let navigate = BrowserCall::Navigate { url: url.clone() };
        let observe = [
            BrowserCall::Snapshot,
            BrowserCall::Screenshot { full_page: false },
        ];
        if !access.allows(&navigate) || !observe.iter().all(|call| access.allows(call)) {
            return Err(BrowserError::Refused(access.refusal().into()));
        }
        if !policy::top_level_url_allowed(&url) {
            return Err(BrowserError::Refused(
                "browser URLs must be http or https".into(),
            ));
        }
        self.inner.check_reopen(session, &navigate)?;
        let tab = self.inner.ensure_agent_tab(session).await?;
        let _action = tab.action_lock.lock().await;
        let what = url.as_str().to_owned();
        let work = async {
            let give_up = Instant::now() + self.inner.config.pause_budget;
            self.inner.wait_for_agent_control(&tab, give_up).await?;
            self.inner.capture(&tab, &url, device).await
        };
        let result = tokio::select! {
            biased;
            why = tab.closed() => Err(BrowserError::Refused(why.into())),
            result = work => result,
        };
        let outcome = if result.is_ok() {
            StepOutcome::Ok
        } else {
            StepOutcome::Failed
        };
        {
            let mut state = lock(&self.inner.state);
            state
                .steps
                .record(session, tab.id, "browser_capture", what, outcome);
        }
        result
    }

    pub fn view_failed(&self, tab: TabId, message: String) {
        let mut state = lock(&self.inner.state);
        if state.pending_views.contains(&tab) {
            state.view_failures.insert(tab, message);
        }
    }

    pub async fn still(&self, tab_id: TabId) -> Result<Vec<u8>, BrowserError> {
        self.inner.check_running()?;
        let tab = self.inner.tab(tab_id)?;
        let shot = crate::actions::send(
            tab.cdp.as_ref(),
            &tab.cdp_session,
            "Page.captureScreenshot",
            json!({"format": "jpeg", "quality": 70}),
        )
        .await?;
        let encoded = shot
            .get("data")
            .and_then(serde_json::Value::as_str)
            .ok_or_else(|| BrowserError::Backend("still frame had no data".into()))?;
        base64::engine::general_purpose::STANDARD
            .decode(encoded)
            .map_err(|err| BrowserError::Backend(format!("still frame base64: {err}")))
    }
}

pub struct BrowserSub {
    pub snapshot: BrowserPush,
    pub events: mpsc::Receiver<BrowserPush>,
    pub frames: watch::Receiver<Option<BrowserPush>>,
    inner: Arc<ServiceInner>,
    tab: TabId,
    id: u64,
}

impl Drop for BrowserSub {
    fn drop(&mut self) {
        self.inner.drop_subscriber(self.tab, self.id);
    }
}

impl ServiceInner {
    fn check_project(&self, project: ProjectId) -> Result<(), BrowserError> {
        if project == self.config.project {
            Ok(())
        } else {
            Err(BrowserError::Refused(
                "browser service project mismatch".into(),
            ))
        }
    }

    fn check_running(&self) -> Result<(), BrowserError> {
        if lock(&self.state).shutdown {
            Err(BrowserError::Backend("browser service is shut down".into()))
        } else {
            Ok(())
        }
    }

    fn tab(&self, tab_id: TabId) -> Result<Arc<TabHandle>, BrowserError> {
        lock(&self.state)
            .tabs
            .get(&tab_id)
            .cloned()
            .ok_or_else(|| BrowserError::Refused("browser tab not found".into()))
    }

    fn remove_tab(&self, tab_id: TabId, why: &'static str) -> Result<Arc<TabHandle>, BrowserError> {
        let tab = {
            let mut state = lock(&self.state);
            let tab = state
                .tabs
                .remove(&tab_id)
                .ok_or_else(|| BrowserError::Refused("browser tab not found".into()))?;
            if state.tabs.is_empty() {
                state.empty_since = Some(Instant::now());
            }
            if let TabOwner::Agent { session } = tab.owner
                && lock(&tab.state).control == Control::Stopped
            {
                state.revoked.insert(session);
            }
            tab
        };
        tab.mark_closed(why);
        self.config.view_host.close_view(tab_id);
        Ok(tab)
    }

    fn close_agent_tab(&self, session: SessionId) -> BrowserReply {
        let tab = {
            let mut state = lock(&self.state);
            state.user_closed.remove(&session);
            state
                .tabs
                .values()
                .find(|tab| matches!(tab.owner, TabOwner::Agent { session: owner } if owner == session))
                .map(|tab| tab.id)
        };
        let closed = tab.and_then(|tab| self.remove_tab(tab, AGENT_CLOSED_TAB).ok());
        let text = match closed {
            Some(tab) => {
                lock(&self.state).steps.record(
                    session,
                    tab.id,
                    "browser_close",
                    "Close the tab",
                    StepOutcome::Ok,
                );
                "Closed this session's browser tab."
            }
            None => "This session has no open browser tab.",
        };
        BrowserReply::Text {
            text: text.into(),
            note: None,
        }
    }

    fn check_reopen(&self, session: SessionId, call: &BrowserCall) -> Result<(), BrowserError> {
        let mut state = lock(&self.state);
        state.resting.retain(|rested| *rested != session);
        if state.revoked.contains(&session) {
            return Err(BrowserError::Stopped);
        }
        if state.user_closed.contains(&session) {
            if !matches!(call, BrowserCall::Navigate { .. }) {
                return Err(BrowserError::Refused(USER_CLOSED_TAB.into()));
            }
            state.user_closed.remove(&session);
        }
        Ok(())
    }

    fn record_user_step(&self, tab: TabId, tool: &str, what: String) {
        lock(&self.state)
            .steps
            .record(SessionId(0), tab, tool, what, StepOutcome::User);
    }

    fn remove_ended_profiles(&self) {
        let (sessions, released) = {
            let mut state = lock(&self.state);
            if state.ended_sessions.is_empty() {
                return;
            }
            let sessions = state.ended_sessions.iter().copied().collect::<Vec<_>>();
            let mut released = Vec::new();
            if state.injected_cdp.is_none() {
                for session in &sessions {
                    let key = views::agent_profile_dir(&self.config.project_root, *session);
                    if !state.tabs.values().any(|tab| tab.view_key == key) {
                        released.extend(state.view_hosts.remove(&key));
                    }
                }
            }
            (sessions, released)
        };
        drop(released);
        for session in sessions {
            match views::remove_agent_profile(&self.config.project_root, session) {
                Ok(_) => {
                    lock(&self.state).ended_sessions.remove(&session);
                    tracing::info!(target: "forge::browser", session = session.0, "removed the ended agent session's browser profile");
                }
                Err(error) => {
                    tracing::debug!(target: "forge::browser", session = session.0, %error, "agent browser profile still in use; retrying later");
                }
            }
        }
    }

    fn prune_closed_views(&self) {
        let mut state = lock(&self.state);
        let closed = state
            .view_hosts
            .iter_mut()
            .filter_map(|(key, host)| host.closed().then(|| key.clone()))
            .collect::<Vec<_>>();
        for key in closed {
            tracing::info!(target: "forge::browser", profile = %key.display(), "web view browser closed; its tabs are gone");
            state.view_hosts.remove(&key);
            state.tabs.retain(|_, tab| tab.view_key != key);
        }
        if state.tabs.is_empty() && state.empty_since.is_none() {
            state.empty_since = Some(Instant::now());
        }
    }

    fn view_key(&self, profile: &Path) -> PathBuf {
        if lock(&self.state).injected_cdp.is_some() {
            PathBuf::new()
        } else {
            profile.to_path_buf()
        }
    }

    async fn view_link(
        self: &Arc<Self>,
        profile: &Path,
    ) -> Result<Option<Arc<dyn CdpLink>>, BrowserError> {
        let _starting = self.host_start_lock.lock().await;
        self.prune_closed_views();
        let key = self.view_key(profile);
        let injected = {
            let state = lock(&self.state);
            if let Some(host) = state.view_hosts.get(&key) {
                return Ok(Some(host.cdp.clone()));
            }
            state.injected_cdp.clone()
        };
        let host = match injected {
            Some(cdp) => Host::injected(cdp),
            None => match Host::attach(profile).await? {
                Some(host) => host,
                None => return Ok(None),
            },
        };
        let cdp = host.cdp.clone();
        if let Err(error) = crate::actions::send_browser(
            cdp.as_ref(),
            "Browser.setDownloadBehavior",
            json!({"behavior": policy::download_behavior()}),
        )
        .await
        {
            tracing::warn!(target: "forge::browser", %error, "web view refused the download policy");
        }
        crate::actions::send_browser(
            cdp.as_ref(),
            "Target.setDiscoverTargets",
            json!({"discover": true}),
        )
        .await?;
        let mut host = host;
        host.event_task = Some(spawn_event_pump(self, cdp.clone()));
        tracing::info!(target: "forge::browser", profile = %profile.display(), "attached to the Forge web view over CDP");
        lock(&self.state).view_hosts.insert(key, host);
        Ok(Some(cdp))
    }

    async fn known_view_targets(&self, profile: &Path) -> HashSet<String> {
        let key = self.view_key(profile);
        let (mut known, link) = {
            let state = lock(&self.state);
            let known = state
                .tabs
                .values()
                .map(|tab| tab.target_id.clone())
                .collect::<HashSet<_>>();
            let link = state.view_hosts.get(&key).map(|host| host.cdp.clone());
            (known, link)
        };
        if let Some(link) = link
            && let Ok(targets) =
                crate::actions::send_browser(link.as_ref(), "Target.getTargets", json!({})).await
        {
            known.extend(views::page_target_ids(&targets));
        }
        known
    }

    async fn create_view_tab(
        self: &Arc<Self>,
        host: &dyn ViewHost,
        owner: TabOwner,
        initial_url: Option<HttpUrl>,
    ) -> Result<Arc<TabHandle>, BrowserError> {
        if !host.attached() {
            return Err(BrowserError::NoWindow);
        }
        let started = Instant::now();
        let _creating = self.view_create_lock.lock().await;
        let profile = views::view_profile(&self.config.project_root, owner);
        let locked_ms = started.elapsed().as_millis();
        let known = self.known_view_targets(&profile).await;
        tracing::debug!(target: "forge::browser::timing", locked_ms, known_ms = started.elapsed().as_millis(), known = known.len(), "new tab: create lock taken, existing targets listed");
        let tab_id = {
            let mut state = lock(&self.state);
            let id = TabId(state.next_tab);
            state.next_tab = state.next_tab.saturating_add(1);
            state.empty_since = None;
            state.pending_views.insert(id);
            id
        };
        let marker = views::marker_url(tab_id);
        tracing::info!(target: "forge::browser", tab = tab_id.0, ?owner, profile = %profile.display(), "asking the Forge window for a web view");
        let result = match host.open_view(tab_id, owner, profile.clone(), marker.clone()) {
            Ok(()) => {
                self.attach_view_tab(host, tab_id, owner, &profile, &marker, &known, initial_url)
                    .await
            }
            Err(error) => Err(error),
        };
        {
            let mut state = lock(&self.state);
            state.pending_views.remove(&tab_id);
            state.view_failures.remove(&tab_id);
        }
        if result.is_err() {
            host.close_view(tab_id);
        }
        tracing::debug!(target: "forge::browser::timing", tab = tab_id.0, total_ms = started.elapsed().as_millis(), ok = result.is_ok(), "new tab: done");
        result
    }

    #[allow(clippy::too_many_arguments)]
    async fn attach_view_tab(
        self: &Arc<Self>,
        host: &dyn ViewHost,
        tab_id: TabId,
        owner: TabOwner,
        profile: &Path,
        marker: &str,
        known: &HashSet<String>,
        initial_url: Option<HttpUrl>,
    ) -> Result<Arc<TabHandle>, BrowserError> {
        let started = Instant::now();
        let deadline = started + VIEW_WAIT;
        let mut last_error = None;
        let mut attempt = 0_u32;
        let mut link_ms = None;
        let (cdp, target_id) = loop {
            if let Some(message) = lock(&self.state).view_failures.remove(&tab_id) {
                return Err(BrowserError::Backend(message));
            }
            if !host.attached() {
                return Err(BrowserError::NoWindow);
            }
            match self.view_link(profile).await {
                Ok(Some(cdp)) => {
                    if link_ms.is_none() {
                        let ms = started.elapsed().as_millis();
                        link_ms = Some(ms);
                        tracing::debug!(target: "forge::browser::timing", tab = tab_id.0, link_ms = ms, polls = attempt, "new tab: CDP link ready (DevToolsActivePort read and connected, or reused)");
                    }
                    let targets =
                        crate::actions::send_browser(cdp.as_ref(), "Target.getTargets", json!({}))
                            .await?;
                    if let Some(target) = views::find_view_target(&targets, marker, known) {
                        break (cdp, target);
                    }
                }
                Ok(None) => {}
                Err(error) => last_error = Some(error),
            }
            if Instant::now() >= deadline {
                return Err(last_error.unwrap_or_else(|| {
                    BrowserError::Backend(
                        "the Forge window did not open the browser view in time".into(),
                    )
                }));
            }
            tokio::time::sleep(view_poll_delay(attempt)).await;
            attempt = attempt.saturating_add(1);
        };
        tracing::debug!(target: "forge::browser::timing", tab = tab_id.0, found_ms = started.elapsed().as_millis(), polls = attempt, "new tab: marker page target found");
        let attached = crate::actions::send_browser(
            cdp.as_ref(),
            "Target.attachToTarget",
            json!({"targetId": target_id, "flatten": true}),
        )
        .await?;
        let session = CdpSession(
            attached
                .get("sessionId")
                .and_then(serde_json::Value::as_str)
                .ok_or_else(|| BrowserError::Backend("attachToTarget returned no session".into()))?
                .to_owned(),
        );
        let tab = Arc::new(TabHandle::new(
            tab_id,
            owner,
            session,
            target_id,
            cdp.clone(),
            self.view_key(profile),
        ));
        tracing::debug!(target: "forge::browser::timing", tab = tab_id.0, attached_ms = started.elapsed().as_millis(), "new tab: attached to the page target");
        self.initialize_tab(cdp.as_ref(), &tab).await?;
        tracing::debug!(target: "forge::browser::timing", tab = tab_id.0, initialized_ms = started.elapsed().as_millis(), "new tab: CDP domains enabled");
        lock(&self.state).tabs.insert(tab_id, tab.clone());
        tracing::info!(target: "forge::browser", tab = tab_id.0, target = %tab.target_id, "web view attached as a browser tab");
        if let Some(url) = initial_url {
            let opened = crate::actions::navigate(
                cdp.as_ref(),
                &tab.cdp_session,
                url.as_str(),
                self.config.settle_quiet,
            )
            .await;
            let mut state = lock(&tab.state);
            state.url = url.as_str().to_owned();
            if let Err(error) = opened {
                state.push_console("error", format!("the page did not open: {error}"));
            }
        }
        Ok(tab)
    }

    async fn ensure_agent_tab(
        self: &Arc<Self>,
        session: SessionId,
    ) -> Result<Arc<TabHandle>, BrowserError> {
        self.prune_closed_views();
        if let Some(tab) = lock(&self.state)
            .tabs
            .values()
            .find(|tab| matches!(tab.owner, TabOwner::Agent { session: owner } if owner == session))
            .cloned()
        {
            return Ok(tab);
        }
        let _creating = self.tab_create_lock.lock().await;
        if let Some(tab) = lock(&self.state)
            .tabs
            .values()
            .find(|tab| matches!(tab.owner, TabOwner::Agent { session: owner } if owner == session))
            .cloned()
        {
            return Ok(tab);
        }
        let owner = TabOwner::Agent { session };
        lock(&self.state).ended_sessions.remove(&session);
        let host = self.config.view_host.clone();
        let tab = self.create_view_tab(host.as_ref(), owner, None).await?;
        let pending = lock(&self.state)
            .pending_steer
            .remove(&session)
            .unwrap_or_default();
        if !pending.is_empty() {
            let mut tab_state = lock(&tab.state);
            for text in pending {
                tab_state.steer.push_back(text);
            }
        }
        Ok(tab)
    }

    async fn initialize_tab(
        &self,
        cdp: &dyn CdpLink,
        tab: &Arc<TabHandle>,
    ) -> Result<(), BrowserError> {
        let session = &tab.cdp_session;
        let enables = [
            ("Page.enable", json!({})),
            ("Runtime.enable", json!({})),
            ("Network.enable", json!({})),
            ("DOM.enable", json!({})),
            ("Accessibility.enable", json!({})),
            (
                "Page.setInterceptFileChooserDialog",
                json!({"enabled": true}),
            ),
        ]
        .map(|(method, params)| crate::actions::send(cdp, session, method, params));
        let device = lock(&tab.state).device;
        futures_util::try_join!(
            futures_util::future::try_join_all(enables),
            crate::actions::set_device(cdp, session, device),
        )?;
        Ok(())
    }

    async fn wait_for_agent_control(
        &self,
        tab: &Arc<TabHandle>,
        finish_by: Instant,
    ) -> Result<(), BrowserError> {
        let give_up = finish_by.min(Instant::now() + self.config.pause_budget);
        loop {
            let notified = tab.control_notify.notified();
            let control = lock(&tab.state).control;
            match control {
                Control::Agent => return Ok(()),
                Control::Stopped => return Err(BrowserError::Stopped),
                Control::Paused | Control::User => {
                    let remaining = give_up.saturating_duration_since(Instant::now());
                    if remaining.is_zero() {
                        return Err(BrowserError::Paused);
                    }
                    // Notification is the fast path; the short timeout is a deliberate
                    // fallback so a control change can never be missed by a registration race.
                    let _ =
                        tokio::time::timeout(remaining.min(Duration::from_millis(10)), notified)
                            .await;
                }
            }
        }
    }

    fn target_for(
        &self,
        tab: &Arc<TabHandle>,
        reference: &Ref,
    ) -> Result<crate::snapshot::SnapshotTarget, BrowserError> {
        let state = lock(&tab.state);
        state
            .refs
            .validate(reference)
            .map_err(|err| BrowserError::Refused(err.to_string()))?;
        state
            .snapshot_targets
            .get(reference.as_str())
            .cloned()
            .ok_or_else(|| {
                BrowserError::Refused("element reference has no target in the snapshot".into())
            })
    }

    fn invalidate_refs(tab: &Arc<TabHandle>) {
        let mut state = lock(&tab.state);
        state.refs.invalidate();
        state.snapshot_targets.clear();
    }

    async fn perform_call(
        self: &Arc<Self>,
        tab: &Arc<TabHandle>,
        call: BrowserCall,
    ) -> Result<BrowserReply, BrowserError> {
        let cdp = tab.cdp.clone();
        let cdp = cdp.as_ref();
        match call {
            BrowserCall::Navigate { url } => {
                if !policy::top_level_url_allowed(&url) {
                    return Err(BrowserError::Refused(
                        "browser URLs must be http or https".into(),
                    ));
                }
                crate::actions::navigate(
                    cdp,
                    &tab.cdp_session,
                    url.as_str(),
                    self.config.settle_quiet,
                )
                .await?;
                {
                    let mut state = lock(&tab.state);
                    state.url = url.as_str().to_owned();
                    state.loading = false;
                }
                Self::invalidate_refs(tab);
                Ok(BrowserReply::Text {
                    text: format!("Navigated to {}", url.as_str()),
                    note: None,
                })
            }
            BrowserCall::Back => {
                let text =
                    crate::actions::back(cdp, &tab.cdp_session, self.config.settle_quiet).await?;
                Self::invalidate_refs(tab);
                Ok(BrowserReply::Text { text, note: None })
            }
            BrowserCall::Snapshot => {
                let compact =
                    crate::actions::snapshot(cdp, &tab.cdp_session, &tab.redactor).await?;
                let mut state = lock(&tab.state);
                state.refs.replace(compact.refs.clone());
                state.snapshot_targets = compact.targets.clone();
                drop(state);
                Ok(BrowserReply::Text {
                    text: compact.text,
                    note: None,
                })
            }
            BrowserCall::Click { target } => {
                let target_state = self.target_for(tab, &target)?;
                let touch = lock(&tab.state).device.spec().touch;
                crate::actions::click_target(
                    cdp,
                    &tab.cdp_session,
                    &target_state,
                    &tab.held,
                    touch,
                    self.config.settle_quiet,
                )
                .await?;
                Self::invalidate_refs(tab);
                Ok(BrowserReply::Text {
                    text: format!("Clicked [{}]", target.as_str()),
                    note: None,
                })
            }
            BrowserCall::Type {
                target,
                text,
                submit,
            } => {
                let target_state = self.target_for(tab, &target)?;
                let touch = lock(&tab.state).device.spec().touch;
                tab.redactor.add_secret(text.clone());
                crate::actions::type_target(
                    cdp,
                    &tab.cdp_session,
                    &target_state,
                    &tab.held,
                    &text,
                    submit,
                    touch,
                    self.config.settle_quiet,
                )
                .await?;
                Self::invalidate_refs(tab);
                Ok(BrowserReply::Text {
                    text: format!("Typed into [{}]", target.as_str()),
                    note: None,
                })
            }
            BrowserCall::PressKey { key } => {
                crate::actions::press_key(
                    cdp,
                    &tab.cdp_session,
                    key.as_str(),
                    self.config.settle_quiet,
                )
                .await?;
                Self::invalidate_refs(tab);
                Ok(BrowserReply::Text {
                    text: format!("Pressed {}", key.as_str()),
                    note: None,
                })
            }
            BrowserCall::WaitFor { what, timeout_s } => {
                let target = match &what {
                    forge_core::browser::WaitTarget::Element { target, .. } => {
                        Some(self.target_for(tab, target)?)
                    }
                    _ => None,
                };
                let text = crate::actions::wait_for(
                    cdp,
                    &tab.cdp_session,
                    &what,
                    timeout_s,
                    target.as_ref(),
                    self.config.settle_quiet,
                )
                .await?;
                Ok(BrowserReply::Text { text, note: None })
            }
            BrowserCall::Assert(assertion) => {
                let target = match &assertion {
                    Assertion::Element { target, .. } => Some(self.target_for(tab, target)?),
                    _ => None,
                };
                let page = crate::actions::evaluate_state(cdp, &tab.cdp_session).await?;
                let (passed, actual) =
                    crate::actions::evaluate_assertion(&assertion, &page, target.as_ref());
                Ok(BrowserReply::Assert {
                    passed,
                    actual: tab.redactor.redact(actual),
                })
            }
            BrowserCall::Screenshot { full_page } => {
                let (png_path, png) = crate::actions::screenshot(
                    cdp,
                    &tab.cdp_session,
                    &self.config.project_root,
                    full_page,
                )
                .await?;
                Ok(BrowserReply::Shot { png_path, png })
            }
            BrowserCall::Console { since } => {
                let lines = lock(&tab.state).console_since(since);
                let text = if lines.is_empty() {
                    "console is empty".into()
                } else {
                    let body = lines
                        .into_iter()
                        .map(|line| format!("{} {}: {}", line.seq, line.level, line.text))
                        .collect::<Vec<_>>()
                        .join("\n");
                    fence_untrusted("the page console", &tab.redactor.redact(body))
                };
                Ok(BrowserReply::Text { text, note: None })
            }
            BrowserCall::Network { since } => {
                let rows = lock(&tab.state).network_since(since);
                let text = if rows.is_empty() {
                    "network log is empty".into()
                } else {
                    let body = rows
                        .into_iter()
                        .map(|row| {
                            let mut line = format!(
                                "{} {} {} status={} type={} ms={} size={}",
                                row.seq,
                                row.method,
                                row.url,
                                row.status.map(|s| s.to_string()).unwrap_or("?".into()),
                                row.kind,
                                row.ms.map(|s| s.to_string()).unwrap_or("?".into()),
                                row.size.map(|s| s.to_string()).unwrap_or("?".into()),
                            );
                            if let Some(error) = row.error {
                                line.push_str(&format!(" error={error}"));
                            }
                            line
                        })
                        .collect::<Vec<_>>()
                        .join("\n");
                    fence_untrusted("the page network log", &tab.redactor.redact(body))
                };
                Ok(BrowserReply::Text { text, note: None })
            }
            BrowserCall::SetDevice { preset: device } => {
                crate::actions::set_device(cdp, &tab.cdp_session, device).await?;
                lock(&tab.state).device = device;
                Ok(BrowserReply::Text {
                    text: format!("Device preset is {device:?}"),
                    note: None,
                })
            }
            BrowserCall::SignIn { label } => {
                let origin = {
                    let state = lock(&tab.state);
                    url::Url::parse(&state.url)
                        .ok()
                        .and_then(|url| url.origin().ascii_serialization().into())
                        .unwrap_or_else(|| state.url.clone())
                };
                let labels = self.signins.labels(&origin);
                if labels.is_empty() || !labels.iter().any(|known| known == &label) {
                    return Err(BrowserError::Refused(format!(
                        "no saved sign-in named {label} is available for {origin}"
                    )));
                }
                let tap = SecretTap::new(cdp, tab.redactor.clone());
                self.signins
                    .inject(&tap, tab.cdp_session.clone(), &label)
                    .await
                    .map_err(|err| BrowserError::Backend(err.to_string()))?;
                Self::invalidate_refs(tab);
                Ok(BrowserReply::Text {
                    text: format!("Used saved sign-in {label}"),
                    note: None,
                })
            }
            BrowserCall::Close => Err(BrowserError::Refused(
                "browser_close is not a page action".into(),
            )),
        }
    }

    async fn capture(
        self: &Arc<Self>,
        tab: &Arc<TabHandle>,
        url: &HttpUrl,
        device: Option<DevicePreset>,
    ) -> Result<PageCapture, BrowserError> {
        let cdp = tab.cdp.clone();
        let cdp = cdp.as_ref();
        if let Some(device) = device {
            crate::actions::set_device(cdp, &tab.cdp_session, device).await?;
            lock(&tab.state).device = device;
        }
        let (console_from, network_from) = {
            let state = lock(&tab.state);
            (state.next_console_seq, state.next_network_seq)
        };
        crate::actions::navigate(
            cdp,
            &tab.cdp_session,
            url.as_str(),
            self.config.settle_quiet,
        )
        .await?;
        {
            let mut state = lock(&tab.state);
            state.url = url.as_str().to_owned();
            state.loading = false;
        }
        Self::invalidate_refs(tab);
        let tree =
            crate::actions::send(cdp, &tab.cdp_session, "Page.getFrameTree", json!({})).await?;
        let frame = tree
            .pointer("/frameTree/frame/id")
            .and_then(serde_json::Value::as_str)
            .ok_or_else(|| BrowserError::Backend("the page has no main frame to capture".into()))?;
        let world = crate::actions::send(
            cdp,
            &tab.cdp_session,
            "Page.createIsolatedWorld",
            json!({"frameId": frame, "worldName": CAPTURE_WORLD, "grantUniveralAccess": false}),
        )
        .await?;
        let context = world
            .get("executionContextId")
            .and_then(serde_json::Value::as_i64)
            .ok_or_else(|| {
                BrowserError::Backend("no isolated world for the capture script".into())
            })?;
        let reply = crate::actions::send(
            cdp,
            &tab.cdp_session,
            "Runtime.evaluate",
            json!({"expression": CAPTURE_SCRIPT, "returnByValue": true, "contextId": context}),
        )
        .await?;
        let mut raw = PageRaw::from_eval(&reply)?;
        raw.html = tab.redactor.redact(&raw.html);
        raw.title = tab.redactor.redact(&raw.title);
        let compact = crate::actions::snapshot(cdp, &tab.cdp_session, &tab.redactor).await?;
        let mut ax_text = compact.text;
        cut(&mut ax_text, AX_MAX);
        let shot = crate::actions::send(
            cdp,
            &tab.cdp_session,
            "Page.captureScreenshot",
            json!({"format": "png", "captureBeyondViewport": false}),
        )
        .await?;
        let encoded = shot.get("data").and_then(serde_json::Value::as_str);
        let png = match encoded {
            Some(encoded) if encoded.len() <= PNG_MAX / 3 * 4 + 4 => {
                base64::engine::general_purpose::STANDARD
                    .decode(encoded)
                    .map_err(|err| BrowserError::Backend(format!("screenshot base64: {err}")))?
            }
            _ => Vec::new(),
        };
        let (status, console_errors) = {
            let state = lock(&tab.state);
            (
                state.document_status(network_from),
                state.console_errors(console_from),
            )
        };
        Ok(PageCapture {
            raw,
            ax_text,
            png,
            status,
            console_errors,
        })
    }

    fn finish_reply(&self, tab: &Arc<TabHandle>, reply: BrowserReply) -> BrowserReply {
        match reply {
            BrowserReply::Text { mut text, note } => {
                let (steer, steer_read_at) = {
                    let mut state = lock(&tab.state);
                    let steer = state.steer.pop_front();
                    let read_at = if steer.is_some() && state.steer.is_empty() {
                        let read_at = now_ms();
                        state.steer_read_at = Some(read_at);
                        Some(read_at)
                    } else {
                        None
                    };
                    (steer, read_at)
                };
                if let Some(read_at) = steer_read_at {
                    ServiceInner::broadcast(
                        tab,
                        BrowserPush::Steer {
                            read_at: Some(read_at),
                        },
                    );
                }
                let user_drove = {
                    let mut state = lock(&tab.state);
                    if state.user_drove {
                        state.user_drove = false;
                        Some("User drove the page; element references were invalidated".to_owned())
                    } else {
                        None
                    }
                };
                let mut notes = Vec::new();
                if let Some(note) = user_drove {
                    notes.push(note);
                }
                if let Some(steer) = steer {
                    text = format!(
                        "[User steer] {steer}
{text}"
                    );
                }
                if let Some(note) = note {
                    notes.push(note);
                }
                BrowserReply::Text {
                    text: tab.redactor.redact(text),
                    note: if notes.is_empty() {
                        None
                    } else {
                        Some(notes.join("; "))
                    },
                }
            }
            BrowserReply::Assert { passed, actual } => BrowserReply::Assert {
                passed,
                actual: tab.redactor.redact(actual),
            },
            BrowserReply::Shot { png_path, png } => BrowserReply::Shot { png_path, png },
        }
    }

    async fn ensure_screencast_for_recording(
        &self,
        tab: &Arc<TabHandle>,
    ) -> Result<(), BrowserError> {
        if lock(&tab.state).screencast_active {
            return Ok(());
        }
        let cdp = tab.cdp.clone();
        let hint = lock(&tab.state).viewport;
        crate::actions::send(
            cdp.as_ref(),
            &tab.cdp_session,
            "Page.startScreencast",
            json!({
                "format":"jpeg",
                "quality":60,
                "maxWidth":hint.width,
                "maxHeight":hint.height,
                "everyNthFrame":1,
            }),
        )
        .await?;
        lock(&tab.state).screencast_active = true;
        Ok(())
    }

    async fn stop_screencast(&self, tab: &Arc<TabHandle>) {
        if !lock(&tab.state).screencast_active {
            return;
        }
        let _ = crate::actions::send(
            tab.cdp.as_ref(),
            &tab.cdp_session,
            "Page.stopScreencast",
            json!({}),
        )
        .await;
        lock(&tab.state).screencast_active = false;
    }

    fn drop_subscriber(self: &Arc<Self>, tab_id: TabId, subscriber: u64) {
        let (tab, should_stop) = {
            let Ok(tab) = self.tab(tab_id) else {
                return;
            };
            let should_stop = {
                let mut state = lock(&tab.state);
                state.subscribers.remove(&subscriber);
                state.subscribers.is_empty() && state.screencast_active && state.recording.is_none()
            };
            (tab, should_stop)
        };
        if should_stop && let Ok(handle) = tokio::runtime::Handle::try_current() {
            let inner = self.clone();
            handle.spawn(async move {
                inner.stop_screencast(&tab).await;
            });
        }
    }

    fn tab_by_session(&self, session: &CdpSession) -> Option<Arc<TabHandle>> {
        lock(&self.state)
            .tabs
            .values()
            .find(|tab| tab.cdp_session == *session)
            .cloned()
    }

    fn tab_by_target(&self, target_id: &str) -> Option<Arc<TabHandle>> {
        lock(&self.state)
            .tabs
            .values()
            .find(|tab| tab.target_id == target_id)
            .cloned()
    }

    fn broadcast(tab: &Arc<TabHandle>, push: BrowserPush) {
        let subscribers = lock(&tab.state)
            .subscribers
            .values()
            .cloned()
            .collect::<Vec<_>>();
        for subscriber in subscribers {
            let _ = subscriber.events.try_send(push.clone());
        }
    }

    async fn handle_frame(
        &self,
        cdp: &dyn CdpLink,
        tab: &Arc<TabHandle>,
        params: serde_json::Value,
    ) {
        let Some(encoded) = params.get("data").and_then(serde_json::Value::as_str) else {
            return;
        };
        let Ok(jpeg) = base64::engine::general_purpose::STANDARD.decode(encoded) else {
            return;
        };
        let seq = params
            .get("sessionId")
            .and_then(serde_json::Value::as_u64)
            .unwrap_or(0);
        let metadata = params
            .get("metadata")
            .cloned()
            .unwrap_or(serde_json::Value::Null);
        let width = metadata
            .get("deviceWidth")
            .and_then(serde_json::Value::as_u64)
            .and_then(|value| u32::try_from(value).ok())
            .unwrap_or(lock(&tab.state).viewport.width);
        let height = metadata
            .get("deviceHeight")
            .and_then(serde_json::Value::as_u64)
            .and_then(|value| u32::try_from(value).ok())
            .unwrap_or(lock(&tab.state).viewport.height);
        let push = frame_push(seq, width, height, jpeg);
        let (senders, frame_for_recording) = {
            let mut state = lock(&tab.state);
            state.latest_frame = Some(push.clone());
            if let BrowserPush::Frame { jpeg, .. } = &push
                && let Some(recorder) = state.recording.as_mut()
            {
                let _ = recorder.record_frame(jpeg);
            }
            let senders = state
                .subscribers
                .values()
                .map(|subscriber| subscriber.frames.clone())
                .collect::<Vec<_>>();
            (senders, push)
        };
        for sender in senders {
            sender.send_replace(Some(frame_for_recording.clone()));
        }
        let ack = params
            .get("sessionId")
            .cloned()
            .unwrap_or(serde_json::Value::Null);
        let _ = cdp
            .send(
                Some(tab.cdp_session.clone()),
                "Page.screencastFrameAck",
                json!({"sessionId": ack}),
            )
            .await;
    }

    fn handle_console(&self, tab: &Arc<TabHandle>, params: &serde_json::Value) {
        let level = params
            .get("type")
            .and_then(serde_json::Value::as_str)
            .unwrap_or("log")
            .to_owned();
        let text = params
            .get("args")
            .and_then(serde_json::Value::as_array)
            .map(|args| {
                args.iter()
                    .map(|arg| {
                        arg.get("value")
                            .and_then(serde_json::Value::as_str)
                            .or_else(|| arg.get("description").and_then(serde_json::Value::as_str))
                            .unwrap_or("")
                            .to_owned()
                    })
                    .filter(|part| !part.is_empty())
                    .collect::<Vec<_>>()
                    .join(" ")
            })
            .unwrap_or_default();
        let text = tab.redactor.redact(text);
        let line = {
            let mut state = lock(&tab.state);
            state.push_console(level, text);
            state.console.back().cloned()
        };
        if let Some(line) = line {
            Self::broadcast(tab, BrowserPush::Console(line));
        }
    }

    fn handle_network(&self, tab: &Arc<TabHandle>, method: &str, params: &serde_json::Value) {
        match method {
            "Network.requestWillBeSent" => {
                let Some(request_id) = params.get("requestId").and_then(serde_json::Value::as_str)
                else {
                    return;
                };
                let request = params
                    .get("request")
                    .cloned()
                    .unwrap_or(serde_json::Value::Null);
                let url = request
                    .get("url")
                    .and_then(serde_json::Value::as_str)
                    .unwrap_or("");
                let url = tab.redactor.redact(policy::mask_url_secrets(url));
                let pending = crate::tab::PendingNetwork {
                    method: request
                        .get("method")
                        .and_then(serde_json::Value::as_str)
                        .unwrap_or("GET")
                        .to_owned(),
                    url,
                    kind: params
                        .get("type")
                        .and_then(serde_json::Value::as_str)
                        .unwrap_or("other")
                        .to_owned(),
                    started_ms: now_ms(),
                    status: None,
                };
                lock(&tab.state).insert_pending_network(request_id.to_owned(), pending);
            }
            "Network.responseReceived" => {
                let Some(request_id) = params.get("requestId").and_then(serde_json::Value::as_str)
                else {
                    return;
                };
                let response = params
                    .get("response")
                    .cloned()
                    .unwrap_or(serde_json::Value::Null);
                let status = response
                    .get("status")
                    .and_then(serde_json::Value::as_u64)
                    .and_then(|value| u16::try_from(value).ok());
                let kind = params
                    .get("type")
                    .and_then(serde_json::Value::as_str)
                    .map(str::to_owned);
                let mut state = lock(&tab.state);
                if let Some(pending) = state.pending_network.get_mut(request_id) {
                    pending.status = status;
                    if let Some(kind) = kind {
                        pending.kind = kind;
                    }
                }
            }
            "Network.loadingFinished" | "Network.loadingFailed" => {
                let Some(request_id) = params.get("requestId").and_then(serde_json::Value::as_str)
                else {
                    return;
                };
                let failed = method == "Network.loadingFailed";
                let size = if failed {
                    None
                } else {
                    params
                        .get("encodedDataLength")
                        .and_then(serde_json::Value::as_u64)
                };
                let error = if failed {
                    Some(
                        params
                            .get("errorText")
                            .and_then(serde_json::Value::as_str)
                            .unwrap_or("loading failed")
                            .to_owned(),
                    )
                } else {
                    None
                };
                let row = {
                    let status = params
                        .get("status")
                        .and_then(serde_json::Value::as_u64)
                        .and_then(|status| u16::try_from(status).ok());
                    let measured = params
                        .get("durationMs")
                        .and_then(serde_json::Value::as_u64)
                        .and_then(|ms| u32::try_from(ms).ok());
                    let mut state = lock(&tab.state);
                    state.pending_network.remove(request_id).map(|pending| {
                        let seq = state.next_network_seq();
                        forge_core::browser::NetworkRow {
                            seq,
                            at_ms: now_ms(),
                            method: pending.method,
                            url: pending.url,
                            status: pending.status.or(status),
                            error,
                            kind: pending.kind,
                            ms: measured.or_else(|| {
                                u32::try_from((now_ms() - pending.started_ms).max(0)).ok()
                            }),
                            size,
                        }
                    })
                };
                if let Some(row) = row {
                    lock(&tab.state).push_network(row.clone());
                    Self::broadcast(tab, BrowserPush::Net(row));
                }
            }
            _ => {}
        }
    }

    async fn history_has_back(cdp: &dyn CdpLink, tab: &TabHandle) -> bool {
        crate::actions::send(
            cdp,
            &tab.cdp_session,
            "Page.getNavigationHistory",
            json!({}),
        )
        .await
        .ok()
        .and_then(|history| {
            history
                .get("currentIndex")
                .and_then(serde_json::Value::as_i64)
        })
        .unwrap_or(0)
            > 0
    }

    async fn handle_page_event(
        &self,
        cdp: &dyn CdpLink,
        tab: &Arc<TabHandle>,
        method: &str,
        params: &serde_json::Value,
    ) {
        let mut changed = false;
        match method {
            "Page.frameStartedLoading" => {
                lock(&tab.state).loading = true;
                changed = true;
            }
            "Page.loadEventFired" => {
                let can_back = Self::history_has_back(cdp, tab).await;
                let mut state = lock(&tab.state);
                state.loading = false;
                state.can_back = can_back;
                changed = true;
            }
            "Page.frameNavigated" => {
                let frame = params
                    .get("frame")
                    .cloned()
                    .unwrap_or(serde_json::Value::Null);
                let top_level = frame.get("parentId").is_none();
                if top_level {
                    let url = frame
                        .get("url")
                        .and_then(serde_json::Value::as_str)
                        .unwrap_or("")
                        .to_owned();
                    {
                        let mut state = lock(&tab.state);
                        state.url = url;
                        state.loading = false;
                        state.refs.invalidate();
                        state.snapshot_targets.clear();
                    }
                    let can_back = Self::history_has_back(cdp, tab).await;
                    lock(&tab.state).can_back = can_back;
                    changed = true;
                }
            }
            _ => {}
        }
        if changed {
            Self::broadcast(tab, tab.page_snapshot());
        }
    }

    async fn handle_popup(
        &self,
        cdp: &dyn CdpLink,
        params: &serde_json::Value,
    ) -> Result<(), BrowserError> {
        let info = params
            .get("targetInfo")
            .cloned()
            .unwrap_or(serde_json::Value::Null);
        if info.get("type").and_then(serde_json::Value::as_str) != Some("page") {
            return Ok(());
        }
        let Some(opener) = info.get("openerId").and_then(serde_json::Value::as_str) else {
            return Ok(());
        };
        let Some(tab) = self.tab_by_target(opener) else {
            return Ok(());
        };
        let popup_id = info
            .get("targetId")
            .and_then(serde_json::Value::as_str)
            .unwrap_or("");
        let url = info
            .get("url")
            .and_then(serde_json::Value::as_str)
            .unwrap_or("");
        if !popup_id.is_empty() {
            let _ = crate::actions::send_browser(
                cdp,
                "Target.closeTarget",
                json!({"targetId": popup_id}),
            )
            .await;
        }
        if let Ok(url) = HttpUrl::new(url) {
            crate::actions::navigate(
                cdp,
                &tab.cdp_session,
                url.as_str(),
                self.config.settle_quiet,
            )
            .await?;
            lock(&tab.state).url = url.as_str().to_owned();
            Self::invalidate_refs(&tab);
        }
        Ok(())
    }

    async fn handle_cdp_event(self: &Arc<Self>, cdp: &dyn CdpLink, event: CdpEvent) {
        if event.method == "Target.targetCreated" {
            let _ = self.handle_popup(cdp, &event.params).await;
            return;
        }
        if event.method == "Target.targetDestroyed" {
            if let Some(target_id) = event
                .params
                .get("targetId")
                .and_then(serde_json::Value::as_str)
            {
                let mut state = lock(&self.state);
                state.tabs.retain(|_, tab| tab.target_id != target_id);
                if state.tabs.is_empty() && state.empty_since.is_none() {
                    state.empty_since = Some(Instant::now());
                }
            }
            return;
        }
        if event.method == "Target.targetInfoChanged" {
            let info = event
                .params
                .get("targetInfo")
                .cloned()
                .unwrap_or(serde_json::Value::Null);
            if let Some(target_id) = info.get("targetId").and_then(serde_json::Value::as_str)
                && let Some(tab) = self.tab_by_target(target_id)
            {
                let mut state = lock(&tab.state);
                if let Some(title) = info.get("title").and_then(serde_json::Value::as_str) {
                    state.title = title.to_owned();
                }
                if let Some(url) = info.get("url").and_then(serde_json::Value::as_str) {
                    state.url = url.to_owned();
                }
                drop(state);
                Self::broadcast(&tab, tab.page_snapshot());
            }
            return;
        }
        let Some(session) = event.session else {
            return;
        };
        let Some(tab) = self.tab_by_session(&session) else {
            return;
        };
        match event.method.as_str() {
            "Page.screencastFrame" => self.handle_frame(cdp, &tab, event.params).await,
            "Runtime.consoleAPICalled" => self.handle_console(&tab, &event.params),
            "Network.requestWillBeSent"
            | "Network.responseReceived"
            | "Network.loadingFinished"
            | "Network.loadingFailed" => {
                self.handle_network(&tab, event.method.as_str(), &event.params);
            }
            "Page.frameStartedLoading" | "Page.loadEventFired" | "Page.frameNavigated" => {
                self.handle_page_event(cdp, &tab, event.method.as_str(), &event.params)
                    .await;
            }
            "Page.javascriptDialogOpening" => {
                let message = event
                    .params
                    .get("message")
                    .and_then(serde_json::Value::as_str)
                    .unwrap_or("JavaScript dialog");
                {
                    let mut state = lock(&tab.state);
                    state.push_console("dialog", format!("dismissed: {message}"));
                }
                let _ = cdp
                    .send(
                        Some(tab.cdp_session.clone()),
                        "Page.handleJavaScriptDialog",
                        json!({"accept": false}),
                    )
                    .await;
            }
            "Page.fileChooserOpened" => {
                let mut state = lock(&tab.state);
                state.push_console("file", "file chooser refused");
            }
            "Runtime.exceptionThrown" => {
                let text = event
                    .params
                    .get("exceptionDetails")
                    .and_then(|details| details.get("text"))
                    .and_then(serde_json::Value::as_str)
                    .unwrap_or("page exception");
                let mut state = lock(&tab.state);
                state.push_console("error", tab.redactor.redact(text));
            }
            _ => {}
        }
    }
}

fn spawn_event_pump(
    inner: &Arc<ServiceInner>,
    cdp: Arc<dyn CdpLink>,
) -> tokio::task::JoinHandle<()> {
    let mut events = cdp.events();
    let weak = Arc::downgrade(inner);
    tokio::spawn(async move {
        while let Some(event) = events.next().await {
            let Some(inner) = weak.upgrade() else {
                break;
            };
            inner.handle_cdp_event(cdp.as_ref(), event).await;
        }
    })
}

fn spawn_idle_watcher(inner: &Arc<ServiceInner>) {
    let Ok(handle) = tokio::runtime::Handle::try_current() else {
        return;
    };
    let weak = Arc::downgrade(inner);
    let timeout = inner.config.idle_timeout;
    if timeout.is_zero() {
        return;
    }
    handle.spawn(async move {
        let tick = timeout
            .min(Duration::from_secs(1))
            .max(Duration::from_millis(10));
        loop {
            tokio::time::sleep(tick).await;
            let Some(inner) = weak.upgrade() else {
                break;
            };
            if lock(&inner.state).shutdown {
                break;
            }
            inner.remove_ended_profiles();
            let host = {
                let mut state = lock(&inner.state);
                let idle = !state.view_hosts.is_empty()
                    && state.tabs.is_empty()
                    && state.pending_views.is_empty();
                if idle {
                    let empty_since = state.empty_since.get_or_insert_with(Instant::now);
                    if empty_since.elapsed() >= timeout {
                        Some(std::mem::take(&mut state.view_hosts))
                    } else {
                        None
                    }
                } else {
                    None
                }
            };
            drop(host);
        }
    });
}
