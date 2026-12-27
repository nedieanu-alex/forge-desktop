use std::collections::{BTreeMap, HashMap, VecDeque};
use std::time::Duration;

use egui::ColorImage;
use forge_core::browser::{
    BrowserStep, BrowserTabView, BrowserView, ConsoleLine, Control, ControlCmd, DevicePreset,
    HttpUrl, NetworkRow, StepOutcome, TabId, TabOwner,
};
use forge_core::ipc_browser::{BrowserServiceReply, HistoryStep, ViewportHint};
use forge_core::{ProjectId, SessionId, UnixMs};

pub mod control;
pub mod devtools;
pub mod empty;
pub mod native;
pub mod page;
pub mod side;
pub mod switcher;
pub mod toolbar;

pub use control::{ControlButtons, control_buttons, control_label};
pub use native::{
    NativePage, StillTimer, WEBVIEW2_DOWNLOAD_URL, menu_covers, overlay_covers, pressed_at,
    rect_covered,
};
pub use page::{BrowserLayout, LayoutNeeds, browser_layout, show_browser};
pub use side::{StepAuthor, current_agent_step, step_author};
pub use switcher::tab_label;
pub use toolbar::{display_url, typed_address};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct BrowserCommandId(pub u64);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BrowserPortOperation {
    View,
    Control,
    Steer,
    OpenUserTab,
    CloseTab,
    MoveTab,
    Navigate,
    History,
    SetDevice,
}

#[derive(Clone, Debug)]
pub enum BrowserPortEvent {
    View(BrowserView),
    Page {
        tab: TabId,
        url: String,
        title: String,
        can_back: bool,
    },
    Frame {
        tab: TabId,
        seq: u64,
        image: ColorImage,
    },
    Console {
        tab: TabId,
        line: ConsoleLine,
    },
    Network {
        tab: TabId,
        row: NetworkRow,
    },
    Steer {
        session: SessionId,
        read_at: Option<UnixMs>,
    },
    Command {
        id: BrowserCommandId,
        operation: BrowserPortOperation,
        result: Result<BrowserServiceReply, String>,
    },
}

pub trait BrowserPort: Send + 'static {
    fn view(&mut self, project: ProjectId) -> BrowserCommandId;
    fn control(&mut self, tab: TabId, cmd: ControlCmd) -> BrowserCommandId;
    fn steer(&mut self, session: SessionId, text: String) -> BrowserCommandId;
    fn open_user_tab(&mut self, project: ProjectId, url: Option<HttpUrl>) -> BrowserCommandId;
    fn close_tab(&mut self, tab: TabId) -> BrowserCommandId;
    fn move_tab(&mut self, tab: TabId, to: u32) -> BrowserCommandId;
    fn navigate(&mut self, tab: TabId, url: HttpUrl) -> BrowserCommandId;
    fn history(&mut self, tab: TabId, step: HistoryStep) -> BrowserCommandId;
    fn set_device(&mut self, tab: TabId, preset: DevicePreset) -> BrowserCommandId;
    fn subscribe(&mut self, tab: TabId, hint: ViewportHint);
    fn unsubscribe(&mut self, tab: TabId);
    fn still(&mut self, _tab: TabId) {}
    fn drain_events(&mut self, budget: Duration) -> Vec<BrowserPortEvent>;
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum RecordedBrowserCommand {
    View {
        project: ProjectId,
    },
    Control {
        tab: TabId,
        cmd: ControlCmd,
    },
    Steer {
        session: SessionId,
        text: String,
    },
    OpenUserTab {
        project: ProjectId,
        url: Option<HttpUrl>,
    },
    CloseTab {
        tab: TabId,
    },
    MoveTab {
        tab: TabId,
        to: u32,
    },
    Navigate {
        tab: TabId,
        url: HttpUrl,
    },
    History {
        tab: TabId,
        step: HistoryStep,
    },
    SetDevice {
        tab: TabId,
        preset: DevicePreset,
    },
    Subscribe {
        tab: TabId,
        hint: ViewportHint,
    },
    Unsubscribe {
        tab: TabId,
    },
}

/// In-memory browser port for headless tests and screenshots. Its view and frames are sample
/// data when constructed with `sample`; the real app never uses this port.
pub struct FakeBrowserPort {
    view: BrowserView,
    events: VecDeque<BrowserPortEvent>,
    recorded: Vec<RecordedBrowserCommand>,
    next: u64,
}

impl FakeBrowserPort {
    pub fn new() -> Self {
        Self {
            view: BrowserView {
                phase: forge_core::browser::BrowserPhase::Ready,
                tabs: Vec::new(),
                steps: Vec::new(),
            },
            events: VecDeque::new(),
            recorded: Vec::new(),
            next: 0,
        }
    }

    pub fn sample() -> Self {
        let session = SessionId(2);
        let first = TabId(1);
        let second = TabId(2);
        let user = TabId(3);
        let at = 17 * 3_600_000 + 41 * 60_000;
        let step = |seq, offset: i64, tool: &str, what: &str, outcome| BrowserStep {
            seq,
            at_ms: at + offset,
            session,
            tab: first,
            tool: tool.to_owned(),
            what: what.to_owned(),
            outcome,
        };
        let mut fake = Self::new();
        fake.view = BrowserView {
            phase: forge_core::browser::BrowserPhase::Running { tabs: 3 },
            tabs: vec![
                BrowserTabView {
                    id: first,
                    owner: TabOwner::Agent { session },
                    url: "http://localhost:3000/blog?page=2".to_owned(),
                    title: "Head 2 · localhost:3000/blog".to_owned(),
                    control: Control::Agent,
                    device: DevicePreset::Desktop,
                },
                BrowserTabView {
                    id: second,
                    owner: TabOwner::Agent {
                        session: SessionId(4),
                    },
                    url: "https://acmeweb.example".to_owned(),
                    title: "SEO bot · acmeweb.example".to_owned(),
                    control: Control::Agent,
                    device: DevicePreset::Desktop,
                },
                BrowserTabView {
                    id: user,
                    owner: TabOwner::User,
                    url: "https://example.com".to_owned(),
                    title: "My tab · example.com".to_owned(),
                    control: Control::User,
                    device: DevicePreset::Desktop,
                },
            ],
            steps: vec![
                step(1, 0, "navigate", "localhost:3000/blog", StepOutcome::Ok),
                step(
                    2,
                    2_000,
                    "read_page",
                    "10 posts, pager found",
                    StepOutcome::Ok,
                ),
                step(3, 5_000, "click", "\"2\" in the pager", StepOutcome::Ok),
                step(4, 9_000, "assert", "URL has ?page=2", StepOutcome::Ok),
                step(5, 12_000, "screenshot", "desktop, 1440 px", StepOutcome::Ok),
                step(
                    6,
                    16_000,
                    "console",
                    "1 warning (image size)",
                    StepOutcome::Info,
                ),
                step(7, 20_000, "click", "\"Next →\"", StepOutcome::Failed),
            ],
        };
        fake
    }

    pub fn with_view(mut self, view: BrowserView) -> Self {
        self.view = view;
        self
    }

    pub fn push_event(&mut self, event: BrowserPortEvent) {
        self.events.push_back(event);
    }

    pub fn push_frame(&mut self, tab: TabId, seq: u64, image: ColorImage) {
        self.push_event(BrowserPortEvent::Frame { tab, seq, image });
    }

    pub fn recorded(&self) -> &[RecordedBrowserCommand] {
        &self.recorded
    }

    fn id(&mut self) -> BrowserCommandId {
        self.next += 1;
        BrowserCommandId(self.next)
    }
}

impl Default for FakeBrowserPort {
    fn default() -> Self {
        Self::new()
    }
}

impl BrowserPort for FakeBrowserPort {
    fn view(&mut self, project: ProjectId) -> BrowserCommandId {
        self.recorded.push(RecordedBrowserCommand::View { project });
        self.events
            .push_back(BrowserPortEvent::View(self.view.clone()));
        self.id()
    }

    fn control(&mut self, tab: TabId, cmd: ControlCmd) -> BrowserCommandId {
        self.recorded
            .push(RecordedBrowserCommand::Control { tab, cmd });
        if let Some(row) = self.view.tabs.iter_mut().find(|row| row.id == tab)
            && let Ok(control) = row.control.apply(cmd)
        {
            row.control = control;
        }
        self.id()
    }

    fn steer(&mut self, session: SessionId, text: String) -> BrowserCommandId {
        self.recorded
            .push(RecordedBrowserCommand::Steer { session, text });
        self.id()
    }

    fn open_user_tab(&mut self, project: ProjectId, url: Option<HttpUrl>) -> BrowserCommandId {
        self.recorded
            .push(RecordedBrowserCommand::OpenUserTab { project, url });
        self.id()
    }

    fn close_tab(&mut self, tab: TabId) -> BrowserCommandId {
        self.recorded.push(RecordedBrowserCommand::CloseTab { tab });
        self.view.tabs.retain(|row| row.id != tab);
        self.id()
    }

    fn move_tab(&mut self, tab: TabId, to: u32) -> BrowserCommandId {
        self.recorded
            .push(RecordedBrowserCommand::MoveTab { tab, to });
        self.id()
    }

    fn navigate(&mut self, tab: TabId, url: HttpUrl) -> BrowserCommandId {
        if let Some(row) = self.view.tabs.iter_mut().find(|row| row.id == tab) {
            row.url = url.as_str().to_owned();
        }
        self.recorded
            .push(RecordedBrowserCommand::Navigate { tab, url });
        self.id()
    }

    fn history(&mut self, tab: TabId, step: HistoryStep) -> BrowserCommandId {
        self.recorded
            .push(RecordedBrowserCommand::History { tab, step });
        self.id()
    }

    fn set_device(&mut self, tab: TabId, preset: DevicePreset) -> BrowserCommandId {
        if let Some(row) = self.view.tabs.iter_mut().find(|row| row.id == tab) {
            row.device = preset;
        }
        self.recorded
            .push(RecordedBrowserCommand::SetDevice { tab, preset });
        self.id()
    }

    fn subscribe(&mut self, tab: TabId, hint: ViewportHint) {
        self.recorded
            .push(RecordedBrowserCommand::Subscribe { tab, hint });
    }

    fn unsubscribe(&mut self, tab: TabId) {
        self.recorded
            .push(RecordedBrowserCommand::Unsubscribe { tab });
    }

    fn drain_events(&mut self, _budget: Duration) -> Vec<BrowserPortEvent> {
        self.events.drain(..).collect()
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum DevtoolsTab {
    #[default]
    Console,
    Network,
    Elements,
    Recording,
}

impl DevtoolsTab {
    pub const ALL: [DevtoolsTab; 4] = [
        DevtoolsTab::Console,
        DevtoolsTab::Network,
        DevtoolsTab::Elements,
        DevtoolsTab::Recording,
    ];

    pub fn label(self) -> &'static str {
        match self {
            DevtoolsTab::Console => "Console",
            DevtoolsTab::Network => "Network",
            DevtoolsTab::Elements => "Elements",
            DevtoolsTab::Recording => "Recording",
        }
    }

    pub fn slug(self) -> &'static str {
        match self {
            DevtoolsTab::Console => "console",
            DevtoolsTab::Network => "network",
            DevtoolsTab::Elements => "elements",
            DevtoolsTab::Recording => "recording",
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct BrowserDrawers {
    pub devtools: bool,
    pub activity: bool,
}

pub const RECENT_PAGES: usize = 5;

fn same_owner_kind(a: &BrowserTabView, b: &BrowserTabView) -> bool {
    matches!(a.owner, TabOwner::Agent { .. }) == matches!(b.owner, TabOwner::Agent { .. })
}

pub fn tab_segment_counts(view: &BrowserView) -> (usize, usize) {
    let agent = view
        .tabs
        .iter()
        .filter(|tab| matches!(tab.owner, TabOwner::Agent { .. }))
        .count();
    (agent, view.tabs.len().saturating_sub(agent))
}

#[derive(Clone, Debug)]
pub struct TabFrame {
    pub seq: u64,
    pub image: ColorImage,
}

/// Latest-frame inbox. Replacement is latest-wins; repaint is a single dirty bit for a whole
/// drain, so a burst of frames never causes a burst of repaints.
#[derive(Default)]
pub struct FrameInbox {
    frames: BTreeMap<TabId, TabFrame>,
    dirty: bool,
}

impl FrameInbox {
    /// Insert a frame when it is newer than the retained one. Returns whether it won.
    pub fn insert(&mut self, tab: TabId, seq: u64, image: ColorImage) -> bool {
        if self.frames.get(&tab).is_some_and(|frame| frame.seq > seq) {
            return false;
        }
        self.frames.insert(tab, TabFrame { seq, image });
        self.dirty = true;
        true
    }

    pub fn get(&self, tab: TabId) -> Option<&TabFrame> {
        self.frames.get(&tab)
    }

    pub fn take_dirty(&mut self) -> bool {
        std::mem::take(&mut self.dirty)
    }
}

/// Local UI state of the main-area browser view. The daemon/browser service stays the truth;
/// this is render state, newest frames, drafts and ephemeral panes.
pub struct BrowserPane {
    pub view: BrowserView,
    pub drawers: BrowserDrawers,
    pub recent: Vec<String>,
    pub empty_focus_done: bool,
    pub ask_agent: bool,
    pub selected: Option<TabId>,
    pub frames: FrameInbox,
    pub textures: HashMap<TabId, egui::TextureHandle>,
    pub console: BTreeMap<TabId, Vec<ConsoleLine>>,
    pub network: BTreeMap<TabId, Vec<NetworkRow>>,
    pub devtools: DevtoolsTab,
    pub steer_drafts: HashMap<SessionId, String>,
    pub steer_reads: HashMap<SessionId, UnixMs>,
    pub address_draft: String,
    pub address_tab: Option<TabId>,
    pub address_url: String,
    pub can_back: HashMap<TabId, bool>,
    pub blocked_notice: Option<String>,
    pub subscribed_tab: Option<TabId>,
    pub project_open: bool,
    pub native_page: Option<NativePage>,
    pub keep_above: Option<f32>,
    pub native_covered: bool,
    pub native_problem: Option<String>,
    pub still_timer: StillTimer,
    pub opening_tab: bool,
    awaited_tab: Option<TabId>,
    restore_tab: Option<TabId>,
    show_agent: Option<SessionId>,
    pub order: Vec<TabId>,
    view_requested: bool,
    view_received: bool,
    view_error: Option<String>,
    view_wait_since: Option<f64>,
}

/// How long the pane waits for its first view before it offers Retry.
pub const VIEW_TIMEOUT_S: f64 = 10.0;

fn recent_form(url: &str) -> Option<String> {
    let (scheme, rest) = url.split_once("://")?;
    if scheme != "http" && scheme != "https" {
        return None;
    }
    let end = rest.find(['/', '?', '#']).unwrap_or(rest.len());
    let host = rest[..end].rsplit('@').next().unwrap_or_default();
    let tail = forge_core::browser::strip_url_query_and_fragment(&rest[end..]);
    Some(format!("{scheme}://{host}{tail}"))
}

impl BrowserPane {
    pub fn new() -> Self {
        Self {
            view: BrowserView {
                phase: forge_core::browser::BrowserPhase::Ready,
                tabs: Vec::new(),
                steps: Vec::new(),
            },
            drawers: BrowserDrawers::default(),
            recent: Vec::new(),
            empty_focus_done: false,
            ask_agent: false,
            selected: None,
            frames: FrameInbox::default(),
            textures: HashMap::new(),
            console: BTreeMap::new(),
            network: BTreeMap::new(),
            devtools: DevtoolsTab::Console,
            steer_drafts: HashMap::new(),
            steer_reads: HashMap::new(),
            address_draft: String::new(),
            address_tab: None,
            address_url: String::new(),
            can_back: HashMap::new(),
            blocked_notice: None,
            subscribed_tab: None,
            project_open: true,
            native_page: None,
            keep_above: None,
            native_covered: false,
            native_problem: None,
            still_timer: StillTimer::default(),
            opening_tab: false,
            awaited_tab: None,
            restore_tab: None,
            show_agent: None,
            order: Vec::new(),
            view_requested: false,
            view_received: false,
            view_error: None,
            view_wait_since: None,
        }
    }

    pub fn sample() -> Self {
        let mut pane = Self::new();
        let fake = FakeBrowserPort::sample();
        pane.apply_events(vec![BrowserPortEvent::View(fake.view.clone())]);
        pane.console.insert(
            TabId(1),
            vec![
                ConsoleLine {
                    seq: 1,
                    at_ms: 17 * 3_600_000 + 42 * 60_000 + 8_000,
                    level: "log".to_owned(),
                    text: "GET /blog?page=2 → 200 · 182 ms".to_owned(),
                },
                ConsoleLine {
                    seq: 2,
                    at_ms: 17 * 3_600_000 + 42 * 60_000 + 8_000,
                    level: "log".to_owned(),
                    text: "No console errors".to_owned(),
                },
                ConsoleLine {
                    seq: 3,
                    at_ms: 17 * 3_600_000 + 42 * 60_000 + 9_000,
                    level: "warn".to_owned(),
                    text: "warn: image /img/post-7.jpg has no width/height".to_owned(),
                },
            ],
        );
        pane
    }

    pub fn restore_selected(&mut self, tab: TabId) {
        self.restore_tab = Some(tab);
    }

    /// An agent asked to show its page: it comes to the front now, and once more when the
    /// asked-for view arrives.
    pub fn show_page_of(&mut self, session: SessionId) {
        self.show_agent = Some(session);
        self.front_page_of(session);
    }

    fn front_page_of(&mut self, session: SessionId) {
        let owner = TabOwner::Agent { session };
        if let Some(tab) = self.view.tabs.iter().find(|tab| tab.owner == owner) {
            self.selected = Some(tab.id);
        }
    }

    pub fn restore_order(&mut self, order: Vec<TabId>) {
        self.order = order;
        self.apply_order();
    }

    fn apply_order(&mut self) {
        if self.order.is_empty() {
            return;
        }
        let order = std::mem::take(&mut self.order);
        let rank = |tab: &BrowserTabView| order.iter().position(|id| *id == tab.id);
        self.view
            .tabs
            .sort_by_key(|tab| rank(tab).unwrap_or(usize::MAX));
        self.order = self.view.tabs.iter().map(|tab| tab.id).collect();
    }

    pub fn move_tab(&mut self, tab: TabId, before: Option<TabId>) {
        let Some(from) = self.view.tabs.iter().position(|row| row.id == tab) else {
            return;
        };
        let moved = self.view.tabs.remove(from);
        let at = match before {
            Some(other) => self.view.tabs.iter().position(|row| row.id == other),
            None => None,
        }
        .unwrap_or_else(|| {
            self.view
                .tabs
                .iter()
                .rposition(|row| same_owner_kind(row, &moved))
                .map_or(self.view.tabs.len(), |last| last + 1)
        });
        self.view.tabs.insert(at, moved);
        self.order = self.view.tabs.iter().map(|row| row.id).collect();
    }

    pub fn tab_counts(&self) -> (usize, usize) {
        tab_segment_counts(&self.view)
    }

    pub fn remember_page(&mut self, url: &str) {
        let Some(stripped) = recent_form(url) else {
            return;
        };
        let url = stripped.as_str();
        if self.recent.first().is_some_and(|first| first == url) {
            return;
        }
        self.recent.retain(|seen| seen != url);
        self.recent.insert(0, url.to_owned());
        self.recent.truncate(RECENT_PAGES);
    }

    pub fn new_tab_pending(&self) -> bool {
        self.opening_tab
            || self.awaited_tab.is_some_and(|tab| {
                self.selected == Some(tab) && !self.view.tabs.iter().any(|row| row.id == tab)
            })
    }

    pub fn selected_tab(&mut self) -> Option<BrowserTabView> {
        if self.new_tab_pending() {
            return None;
        }
        let valid = self
            .selected
            .and_then(|id| self.view.tabs.iter().find(|tab| tab.id == id))
            .cloned();
        if valid.is_none() {
            self.selected = self.view.tabs.first().map(|tab| tab.id);
        }
        let selected = self.selected?;
        self.view
            .tabs
            .iter()
            .find(|tab| tab.id == selected)
            .cloned()
    }

    /// Apply a bounded batch of port events. Returns whether a repaint is needed for frames.
    pub fn apply_events(&mut self, events: Vec<BrowserPortEvent>) -> bool {
        for event in events {
            match event {
                BrowserPortEvent::View(view) => {
                    if self
                        .awaited_tab
                        .is_some_and(|tab| view.tabs.iter().any(|row| row.id == tab))
                    {
                        self.awaited_tab = None;
                    }
                    self.view = view;
                    for index in (0..self.view.tabs.len()).rev() {
                        let url = self.view.tabs[index].url.clone();
                        self.remember_page(&url);
                    }
                    self.order = self.view.tabs.iter().map(|tab| tab.id).collect();
                    if let Some(tab) = self.restore_tab.take()
                        && self.view.tabs.iter().any(|row| row.id == tab)
                    {
                        self.selected = Some(tab);
                    }
                    if let Some(session) = self.show_agent.take() {
                        self.front_page_of(session);
                    }
                    self.view_received = true;
                    self.view_error = None;
                    self.view_wait_since = None;
                }
                BrowserPortEvent::Page {
                    tab,
                    url,
                    title,
                    can_back,
                } => {
                    self.remember_page(&url);
                    if let Some(row) = self.view.tabs.iter_mut().find(|row| row.id == tab) {
                        row.url = url;
                        row.title = title;
                    }
                    self.can_back.insert(tab, can_back);
                }
                BrowserPortEvent::Frame { tab, seq, image } => {
                    self.frames.insert(tab, seq, image);
                }
                BrowserPortEvent::Console { tab, line } => {
                    let lines = self.console.entry(tab).or_default();
                    lines.push(line);
                    if lines.len() > 200 {
                        let drop = lines.len() - 200;
                        lines.drain(..drop);
                    }
                }
                BrowserPortEvent::Network { tab, row } => {
                    let rows = self.network.entry(tab).or_default();
                    rows.push(row);
                    if rows.len() > 200 {
                        let drop = rows.len() - 200;
                        rows.drain(..drop);
                    }
                }
                BrowserPortEvent::Steer {
                    session, read_at, ..
                } => {
                    if let Some(read_at) = read_at {
                        self.steer_reads.insert(session, read_at);
                    } else {
                        self.steer_reads.remove(&session);
                    }
                }
                BrowserPortEvent::Command {
                    operation, result, ..
                } => match (operation, result) {
                    (BrowserPortOperation::View, Err(error)) => {
                        if !self.view_received {
                            self.view_error = Some(error);
                        }
                    }
                    (BrowserPortOperation::OpenUserTab, Ok(BrowserServiceReply::Tab { tab }))
                        if self.opening_tab =>
                    {
                        self.selected = Some(tab);
                        self.opening_tab = false;
                        if !self.view.tabs.iter().any(|row| row.id == tab) {
                            self.awaited_tab = Some(tab);
                        }
                        self.blocked_notice = None;
                    }
                    (operation, Err(error)) => {
                        if operation == BrowserPortOperation::OpenUserTab {
                            self.opening_tab = false;
                        }
                        self.blocked_notice = Some(command_failure_text(operation, &error));
                    }
                    _ => {}
                },
            }
        }
        self.frames.take_dirty()
    }

    /// Ask for the view again (Retry, or the pane was reopened). A view already on screen
    /// stays there until the fresh one arrives.
    pub fn refresh_view(&mut self) {
        self.view_requested = false;
        self.view_error = None;
        self.view_wait_since = None;
    }

    pub fn take_view_needed(&mut self) -> bool {
        if self.view_requested {
            false
        } else {
            self.view_requested = true;
            true
        }
    }
}

impl Default for BrowserPane {
    fn default() -> Self {
        Self::new()
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum BrowserAction {
    Control { tab: TabId, cmd: ControlCmd },
    Steer { session: SessionId, text: String },
    OpenUserTab { url: Option<HttpUrl> },
    CloseTab { tab: TabId },
    MoveTab { tab: TabId, to: u32 },
    Navigate { tab: TabId, url: HttpUrl },
    History { tab: TabId, step: HistoryStep },
    SetDevice { tab: TabId, preset: DevicePreset },
    Subscribe { tab: TabId, hint: ViewportHint },
    Unsubscribe { tab: TabId },
    Still { tab: TabId },
    AskAgent,
}

#[derive(Clone, Debug, Default)]
pub struct BrowserOutput {
    pub actions: Vec<BrowserAction>,
}

/// Unix milliseconds as a compact HH:MM:SS clock, in UTC.
pub fn clock_hms(at_ms: UnixMs) -> String {
    let seconds = at_ms.div_euclid(1_000).rem_euclid(86_400);
    let h = seconds / 3_600;
    let m = (seconds % 3_600) / 60;
    let s = seconds % 60;
    format!("{h:02}:{m:02}:{s:02}")
}

/// The steer line under the input. Pure because its copy is a state table.
pub fn steer_status(read_at: Option<UnixMs>) -> String {
    match read_at {
        None => "not read yet".to_owned(),
        Some(at) => format!("read {}", clock_hms(at)),
    }
}

/// What the pane shows before its first view: never an endless spinner.
#[derive(Clone, Debug, PartialEq)]
pub enum WaitingState {
    NoProject,
    Connecting { retry_in_s: f64 },
    Failed(String),
    TimedOut,
}

/// Decide the waiting state at egui time `now`; starts the wait clock on first call.
pub fn waiting_state(pane: &mut BrowserPane, now: f64) -> WaitingState {
    if !pane.project_open {
        return WaitingState::NoProject;
    }
    if let Some(error) = &pane.view_error {
        return WaitingState::Failed(error.clone());
    }
    let since = *pane.view_wait_since.get_or_insert(now);
    let waited = now - since;
    if waited >= VIEW_TIMEOUT_S {
        WaitingState::TimedOut
    } else {
        WaitingState::Connecting {
            retry_in_s: VIEW_TIMEOUT_S - waited,
        }
    }
}

fn show_waiting(ui: &mut egui::Ui, theme: &crate::theme::Theme, pane: &mut BrowserPane) {
    let c = theme.colors;
    let now = ui.input(|input| input.time);
    let state = waiting_state(pane, now);
    let (title, detail, retry) = match &state {
        WaitingState::NoProject => (
            "No project open".to_owned(),
            "Open a project to use the agent browser.".to_owned(),
            false,
        ),
        WaitingState::Connecting { retry_in_s } => {
            ui.ctx()
                .request_repaint_after(Duration::from_secs_f64(retry_in_s.max(0.1)));
            (
                "Connecting to the browser…".to_owned(),
                String::new(),
                false,
            )
        }
        WaitingState::Failed(error) => ("Can't reach the browser".to_owned(), error.clone(), true),
        WaitingState::TimedOut => (
            "The browser isn't answering".to_owned(),
            format!(
                "No reply from the Forge daemon after {} seconds.",
                VIEW_TIMEOUT_S as u32
            ),
            true,
        ),
    };
    ui.centered_and_justified(|ui| {
        ui.vertical_centered(|ui| {
            ui.label(
                egui::RichText::new(title)
                    .font(crate::theme::font_regular(theme.text.page_title))
                    .color(if retry { c.text } else { c.text_muted }),
            );
            if !detail.is_empty() {
                ui.add_space(theme.space.s8);
                ui.label(
                    egui::RichText::new(detail)
                        .font(crate::theme::font_regular(theme.text.base))
                        .color(c.text_muted),
                );
            }
            if retry {
                ui.add_space(theme.space.s16);
                if control::button(ui, theme, "Retry", true, false).clicked() {
                    pane.refresh_view();
                }
            }
        });
    });
}

pub fn command_failure_text(operation: BrowserPortOperation, error: &str) -> String {
    let what = match operation {
        BrowserPortOperation::OpenUserTab => "Couldn't open a tab",
        BrowserPortOperation::CloseTab => "Couldn't close the tab",
        BrowserPortOperation::MoveTab => "Couldn't move the tab",
        BrowserPortOperation::Navigate => "Couldn't open that address",
        BrowserPortOperation::History => "Couldn't move the page",
        BrowserPortOperation::SetDevice => "Couldn't switch the device",
        BrowserPortOperation::Steer => "Couldn't send the note to the agent",
        BrowserPortOperation::Control => return error.to_owned(),
        BrowserPortOperation::View => "Browser request failed",
    };
    format!("{what}: {error}")
}

fn sync_subscription(
    pane: &mut BrowserPane,
    selected: Option<TabId>,
    size: egui::Vec2,
    out: &mut BrowserOutput,
) {
    if pane.subscribed_tab == selected {
        return;
    }
    if let Some(old) = pane.subscribed_tab.take() {
        out.actions.push(BrowserAction::Unsubscribe { tab: old });
    }
    if let Some(tab) = selected {
        out.actions.push(BrowserAction::Subscribe {
            tab,
            hint: ViewportHint {
                width: size.x.max(1.0) as u32,
                height: size.y.max(1.0) as u32,
            },
        });
        pane.subscribed_tab = Some(tab);
    }
}
