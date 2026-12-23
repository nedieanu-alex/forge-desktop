//! Agent-browser domain types. These types are pure data and validation; process launching,
//! CDP transport and service policy live outside `forge-core`.

use std::collections::HashSet;
use std::path::PathBuf;

use serde::{Deserialize, Deserializer, Serialize, Serializer};

use crate::{SessionId, UnixMs};

fn serialize_base64<T, S>(bytes: &T, serializer: S) -> Result<S::Ok, S::Error>
where
    T: AsRef<[u8]> + ?Sized,
    S: Serializer,
{
    use base64::Engine;
    serializer.serialize_str(&base64::engine::general_purpose::STANDARD.encode(bytes.as_ref()))
}

fn deserialize_base64<'de, D>(deserializer: D) -> Result<Vec<u8>, D::Error>
where
    D: Deserializer<'de>,
{
    use base64::Engine;
    let text = String::deserialize(deserializer)?;
    base64::engine::general_purpose::STANDARD
        .decode(text)
        .map_err(serde::de::Error::custom)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(transparent)]
pub struct TabId(pub u64);

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(tag = "owner", rename_all = "snake_case")]
pub enum TabOwner {
    /// One agent session. The session, not one turn, owns the tab.
    Agent {
        session: SessionId,
    },
    User,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Control {
    Agent,
    /// Agent calls wait while the user decides.
    Paused,
    User,
    /// Browser use was revoked for this session or the tab was stopped.
    Stopped,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ControlCmd {
    Pause,
    Resume,
    TakeOver,
    HandBack,
    /// Revoke browser use. The agent's turn keeps running.
    Stop,
    /// Restart a stopped tab under agent control.
    Restart,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
#[error("cannot apply {cmd:?} while browser control is {from:?}")]
pub struct ControlError {
    pub from: Control,
    pub cmd: ControlCmd,
}

impl Control {
    /// The pure control transition table. Effects belong to the browser service.
    pub fn apply(self, cmd: ControlCmd) -> Result<Control, ControlError> {
        let next = match (self, cmd) {
            (Control::Agent, ControlCmd::Pause) => Control::Paused,
            (Control::Paused, ControlCmd::Resume) => Control::Agent,
            (Control::Agent | Control::Paused, ControlCmd::TakeOver) => Control::User,
            (Control::User, ControlCmd::HandBack) => Control::Agent,
            (_, ControlCmd::Stop) => Control::Stopped,
            (Control::Stopped, ControlCmd::Restart) => Control::Agent,
            _ => {
                return Err(ControlError { from: self, cmd });
            }
        };
        Ok(next)
    }

    pub fn initial(owner: TabOwner) -> Control {
        match owner {
            TabOwner::Agent { .. } => Control::Agent,
            TabOwner::User => Control::User,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DevicePreset {
    /// No emulation: the page fills the pane at the screen's own scale.
    Desktop,
    /// Laptop 1280×800 at DPR 2.
    Laptop,
    /// Tablet 820×1180 at DPR 2 with touch.
    Tablet,
    /// Phone 390×844 at DPR 3 with touch and a mobile user agent.
    Phone,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct DeviceSpec {
    pub width: u32,
    pub height: u32,
    pub dpr: u8,
    pub touch: bool,
    pub mobile_ua: bool,
}

impl DevicePreset {
    pub const ALL: [DevicePreset; 4] = [
        DevicePreset::Desktop,
        DevicePreset::Laptop,
        DevicePreset::Tablet,
        DevicePreset::Phone,
    ];

    pub fn spec(self) -> DeviceSpec {
        match self {
            DevicePreset::Desktop => DeviceSpec {
                width: 1440,
                height: 900,
                dpr: 1,
                touch: false,
                mobile_ua: false,
            },
            DevicePreset::Laptop => DeviceSpec {
                width: 1280,
                height: 800,
                dpr: 2,
                touch: false,
                mobile_ua: false,
            },
            DevicePreset::Tablet => DeviceSpec {
                width: 820,
                height: 1180,
                dpr: 2,
                touch: true,
                mobile_ua: false,
            },
            DevicePreset::Phone => DeviceSpec {
                width: 390,
                height: 844,
                dpr: 3,
                touch: true,
                mobile_ua: true,
            },
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum BrowserAccess {
    None,
    /// Observation and navigation, no input or sign-in.
    ReadOnly,
    Full,
}

pub const WAIT_FOR_MAX_S: u8 = 30;

impl BrowserAccess {
    pub fn refusal(self) -> &'static str {
        match self {
            BrowserAccess::None => {
                "this turn has no browser tools; carry on without them and tell the user what you needed to see"
            }
            BrowserAccess::ReadOnly | BrowserAccess::Full => {
                "Plan and Ask turns only look at pages; ask the user to switch to Build to click, type or press keys"
            }
        }
    }

    /// The one access table, used by the service and by the tool list.
    pub fn allows(self, call: &BrowserCall) -> bool {
        match self {
            BrowserAccess::None => false,
            BrowserAccess::Full => true,
            BrowserAccess::ReadOnly => matches!(
                call,
                BrowserCall::Navigate { .. }
                    | BrowserCall::Back
                    | BrowserCall::Snapshot
                    | BrowserCall::WaitFor { .. }
                    | BrowserCall::Assert(_)
                    | BrowserCall::Screenshot { .. }
                    | BrowserCall::Console { .. }
                    | BrowserCall::Network { .. }
                    | BrowserCall::SetDevice { .. }
                    | BrowserCall::Close
            ),
        }
    }

    /// Unprefixed MCP tool names. `browser_sign_in` is never listed here.
    pub fn tool_names(self) -> Vec<&'static str> {
        let read_only = [
            "browser_navigate",
            "browser_back",
            "browser_snapshot",
            "browser_wait_for",
            "browser_assert",
            "browser_screenshot",
            "browser_console",
            "browser_network",
            "browser_set_device",
            "browser_close",
        ];
        match self {
            BrowserAccess::None => Vec::new(),
            BrowserAccess::ReadOnly => read_only.to_vec(),
            BrowserAccess::Full => {
                let mut names = read_only.to_vec();
                names.splice(3..3, ["browser_click", "browser_type", "browser_press_key"]);
                names
            }
        }
    }
}

/// A validated element reference. References are minted by one snapshot generation and are
/// never interpreted as CSS selectors.
#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize)]
#[serde(transparent)]
pub struct Ref(String);

impl Ref {
    /// Validate reference syntax (`e` followed by decimal digits).
    pub fn new(text: impl Into<String>) -> Result<Self, InvalidBrowserInput> {
        let text = text.into();
        let valid = text.len() > 1
            && text.len() <= 32
            && text.starts_with('e')
            && text[1..].bytes().all(|b| b.is_ascii_digit());
        if !valid {
            return Err(InvalidBrowserInput::new(
                "element reference must be e followed by decimal digits",
            ));
        }
        Ok(Ref(text))
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl<'de> Deserialize<'de> for Ref {
    fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
    where
        D: Deserializer<'de>,
    {
        let text = String::deserialize(deserializer)?;
        Self::new(text).map_err(serde::de::Error::custom)
    }
}

/// Snapshot-scoped reference table. Navigation and user driving invalidate the whole table.
#[derive(Debug, Clone, Default)]
pub struct RefTable {
    generation: u64,
    live: HashSet<String>,
}

impl RefTable {
    pub fn generation(&self) -> u64 {
        self.generation
    }

    pub fn replace(&mut self, refs: impl IntoIterator<Item = Ref>) -> u64 {
        self.generation = self.generation.saturating_add(1);
        self.live = refs.into_iter().map(|r| r.0).collect();
        self.generation
    }

    /// Invalidate every reference after navigation or user input.
    pub fn invalidate(&mut self) {
        self.generation = self.generation.saturating_add(1);
        self.live.clear();
    }

    pub fn validate(&self, reference: &Ref) -> Result<(), InvalidBrowserInput> {
        if self.live.contains(reference.as_str()) {
            Ok(())
        } else {
            Err(InvalidBrowserInput::new(
                "element reference is stale or unknown; take a fresh snapshot",
            ))
        }
    }
}

/// A validated top-level HTTP(S) URL.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize)]
#[serde(transparent)]
pub struct HttpUrl(String);

impl HttpUrl {
    pub fn new(text: impl Into<String>) -> Result<Self, InvalidBrowserInput> {
        let text = text.into();
        let parsed = url::Url::parse(&text)
            .map_err(|err| InvalidBrowserInput::new(format!("invalid URL: {err}")))?;
        if !matches!(parsed.scheme(), "http" | "https") {
            return Err(InvalidBrowserInput::new(
                "browser URLs must be http or https",
            ));
        }
        if parsed.host_str().is_none() {
            return Err(InvalidBrowserInput::new("browser URL must have a host"));
        }
        Ok(HttpUrl(text))
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }
}

/// Remove query and fragment components from URL text. URLs encode both characters when they
/// belong to a path, so the first raw `?` or `#` starts the removable suffix.
pub fn strip_url_query_and_fragment(text: &str) -> String {
    let end = text.find(['?', '#']).unwrap_or(text.len());
    text[..end].to_owned()
}

impl<'de> Deserialize<'de> for HttpUrl {
    fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
    where
        D: Deserializer<'de>,
    {
        let text = String::deserialize(deserializer)?;
        Self::new(text).map_err(serde::de::Error::custom)
    }
}

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("{0}")]
pub struct InvalidBrowserInput(String);

impl InvalidBrowserInput {
    fn new(text: impl Into<String>) -> Self {
        InvalidBrowserInput(text.into())
    }
}

impl Serialize for InvalidBrowserInput {
    fn serialize<S>(&self, serializer: S) -> Result<S::Ok, S::Error>
    where
        S: Serializer,
    {
        serializer.serialize_str(&self.0)
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(transparent)]
pub struct Key(String);

impl Key {
    pub fn new(text: impl Into<String>) -> Result<Self, InvalidBrowserInput> {
        let text = text.into();
        if text.is_empty() || text.len() > 64 || text.chars().any(char::is_control) {
            return Err(InvalidBrowserInput::new("invalid key name"));
        }
        Ok(Key(text))
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "wait", content = "value", rename_all = "snake_case")]
pub enum WaitTarget {
    UrlContains(String),
    TitleContains(String),
    TextVisible(String),
    Element {
        target: Ref,
        state: ElementState,
    },
    /// No new network or lifecycle activity for a short quiet period.
    Settled,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ElementState {
    Exists,
    Visible,
    Enabled,
    Hidden,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "assert", content = "value", rename_all = "snake_case")]
pub enum Assertion {
    UrlContains(String),
    TitleContains(String),
    TextVisible(String),
    Element { target: Ref, state: ElementState },
}

/// One browser action exposed to an agent. No call carries a tab id; the daemon derives the
/// caller's session and therefore the tab.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "browser_call", rename_all = "snake_case")]
pub enum BrowserCall {
    Navigate {
        url: HttpUrl,
    },
    Back,
    Snapshot,
    Click {
        target: Ref,
    },
    Type {
        target: Ref,
        text: String,
        /// Whether to submit with Enter afterwards.
        submit: bool,
    },
    PressKey {
        key: Key,
    },
    /// Wait for a condition, bounded by the service.
    WaitFor {
        what: WaitTarget,
        timeout_s: u8,
    },
    Assert(Assertion),
    Screenshot {
        full_page: bool,
    },
    Console {
        /// Only lines after this sequence.
        since: Option<u64>,
    },
    /// Read recent network rows. Headers and bodies are never included.
    Network {
        /// Only rows after this sequence.
        since: Option<u64>,
    },
    SetDevice {
        preset: DevicePreset,
    },
    /// Use a labelled saved sign-in. Values never reach the model.
    SignIn {
        /// User-visible Vault label.
        label: String,
    },
    Close,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "browser_reply", rename_all = "snake_case")]
pub enum BrowserReply {
    Text {
        text: String,
        /// Note such as a restart or user-driving notice.
        note: Option<String>,
    },
    Shot {
        png_path: PathBuf,
        /// PNG bytes for clients that can display them. Base64 at the IPC boundary.
        #[serde(
            serialize_with = "serialize_base64",
            deserialize_with = "deserialize_base64"
        )]
        png: Vec<u8>,
    },
    Assert {
        passed: bool,
        actual: String,
    },
}

/// Browser-domain failure callers can act on. Transport failures stay in `IpcError`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, thiserror::Error)]
// Adjacent tagging: an internally tagged enum cannot carry `Refused(String)`.
#[serde(tag = "browser_error", content = "detail", rename_all = "snake_case")]
pub enum BrowserError {
    #[error("{0}")]
    Refused(String),
    /// The user paused or took over and the wait budget elapsed.
    #[error(
        "the user has paused or taken over the browser, so nothing was done; do other work, or ask them to hand it back, before you call again"
    )]
    Paused,
    #[error("browser use was stopped by the user; do not retry, ask them")]
    Stopped,
    #[error("browser backend: {0}")]
    Backend(String),
    #[error("Open Forge to use the browser")]
    NoWindow,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BrowserTabView {
    pub id: TabId,
    pub owner: TabOwner,
    pub url: String,
    pub title: String,
    pub control: Control,
    pub device: DevicePreset,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BrowserView {
    pub phase: BrowserPhase,
    pub tabs: Vec<BrowserTabView>,
    pub steps: Vec<BrowserStep>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BrowserStep {
    pub seq: u64,
    pub at_ms: UnixMs,
    pub session: SessionId,
    pub tab: TabId,
    pub tool: String,
    pub what: String,
    pub outcome: StepOutcome,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum StepOutcome {
    Ok,
    Failed,
    Info,
    /// User action or steer.
    User,
}

/// Derived browser phase. Never stored as truth.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "phase", rename_all = "snake_case")]
pub enum BrowserPhase {
    Ready,
    Starting,
    Running {
        tabs: u32,
    },
    /// Browser crashed. The next action may restart once.
    Crashed {
        message: String,
    },
}

/// JPEG frame bytes. Base64 at the IPC boundary.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FrameBytes(Vec<u8>);

impl FrameBytes {
    pub fn new(bytes: Vec<u8>) -> Self {
        FrameBytes(bytes)
    }

    pub fn as_slice(&self) -> &[u8] {
        &self.0
    }

    pub fn into_vec(self) -> Vec<u8> {
        self.0
    }
}

impl Serialize for FrameBytes {
    fn serialize<S>(&self, serializer: S) -> Result<S::Ok, S::Error>
    where
        S: Serializer,
    {
        serialize_base64(&self.0, serializer)
    }
}

impl<'de> Deserialize<'de> for FrameBytes {
    fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
    where
        D: Deserializer<'de>,
    {
        deserialize_base64(deserializer).map(FrameBytes)
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ConsoleLine {
    pub seq: u64,
    pub at_ms: UnixMs,
    pub level: String,
    pub text: String,
}

/// One redacted network row. Headers and bodies are deliberately absent.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct NetworkRow {
    pub seq: u64,
    pub at_ms: UnixMs,
    pub method: String,
    /// URL with known token query parameters masked.
    pub url: String,
    pub status: Option<u16>,
    /// Network failure when the request never received an HTTP status.
    pub error: Option<String>,
    pub kind: String,
    /// Duration in milliseconds when known.
    pub ms: Option<u32>,
    /// Encoded response size when known.
    pub size: Option<u64>,
}

/// Ephemeral or durable browser push. Frames are always ephemeral; lifecycle and control
/// changes are the durable subset chosen by the daemon.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "push", rename_all = "snake_case")]
pub enum BrowserPush {
    Page {
        url: String,
        title: String,
        loading: bool,
        can_back: bool,
        control: Control,
        device: DevicePreset,
        /// When the tab session's newest steer text was read, if it was read.
        steer_read_at: Option<UnixMs>,
    },
    Frame {
        seq: u64,
        w: u32,
        h: u32,
        jpeg: FrameBytes,
    },
    Console(ConsoleLine),
    Net(NetworkRow),
    Steer {
        read_at: Option<UnixMs>,
    },
    Dropped,
    OpenView {
        tab: TabId,
        owner: TabOwner,
        profile: PathBuf,
        url: String,
    },
    CloseView {
        tab: TabId,
    },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MouseButton {
    Left,
    Middle,
    Right,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
pub struct KeyMods {
    pub alt: bool,
    pub ctrl: bool,
    pub meta: bool,
    pub shift: bool,
}

/// Input forwarded only while the user controls the tab. Coordinates are page CSS pixels.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "input", rename_all = "snake_case")]
pub enum BrowserInput {
    Move {
        x: i32,
        y: i32,
    },
    Down {
        x: i32,
        y: i32,
        button: MouseButton,
        clicks: u8,
    },
    Up {
        x: i32,
        y: i32,
        button: MouseButton,
    },
    Wheel {
        x: i32,
        y: i32,
        dx: i32,
        dy: i32,
    },
    Key {
        down: bool,
        key: String,
        code: String,
        mods: KeyMods,
        text: Option<String>,
    },
    Text {
        text: String,
    },
}

/// (tool name, step text) for one browser call. The only place step text is written.
pub fn describe(call: &BrowserCall) -> (&'static str, String) {
    match call {
        BrowserCall::Navigate { url } => (
            "browser_navigate",
            format!("Navigate to {}", strip_url_query_and_fragment(url.as_str())),
        ),
        BrowserCall::Back => ("browser_back", "Go back".into()),
        BrowserCall::Snapshot => ("browser_snapshot", "Read page snapshot".into()),
        BrowserCall::Click { target } => ("browser_click", format!("Click [{}]", target.as_str())),
        BrowserCall::Type { target, submit, .. } => {
            let suffix = if *submit { " and submit" } else { "" };
            (
                "browser_type",
                format!("Type into [{}]{suffix}", target.as_str()),
            )
        }
        BrowserCall::PressKey { key } => ("browser_press_key", format!("Press {}", key.as_str())),
        BrowserCall::WaitFor { timeout_s, .. } => {
            ("browser_wait_for", format!("Wait up to {timeout_s}s"))
        }
        BrowserCall::Assert(_) => ("browser_assert", "Assert page state".into()),
        BrowserCall::Screenshot { full_page } => {
            if *full_page {
                ("browser_screenshot", "Capture full-page screenshot".into())
            } else {
                ("browser_screenshot", "Capture screenshot".into())
            }
        }
        BrowserCall::Console { .. } => ("browser_console", "Read console".into()),
        BrowserCall::Network { .. } => ("browser_network", "Read network".into()),
        BrowserCall::SetDevice { preset } => {
            ("browser_set_device", format!("Switch to {preset:?}"))
        }
        BrowserCall::SignIn { label } => ("browser_sign_in", format!("Use saved sign-in {label}")),
        BrowserCall::Close => ("browser_close", "Close the tab".into()),
    }
}
