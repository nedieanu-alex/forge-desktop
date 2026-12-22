use std::fmt;
use std::str::FromStr;

use serde::{Deserialize, Deserializer, Serialize, Serializer};

use crate::ProjectId;
use crate::hydra::UiAccess;

pub const MAX_TYPED_TEXT: usize = 4096;
pub const MAX_WAIT_S: u8 = 50;
const MAX_REF_DIGITS: usize = 8;
const MAX_ID_HEAD: usize = 48;
const MAX_ID_TAIL: usize = 32;

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum UiParseError {
    #[error("`{0}` is not a ref: use n followed by 1 to 8 digits, such as n12")]
    Ref(String),
    #[error("`{0}` is not an id: use lowercase words like title.window.close or session.row:42")]
    Id(String),
}

#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(try_from = "String", into = "String")]
pub struct UiRef(String);

impl UiRef {
    pub fn from_index(index: u32) -> Result<Self, UiParseError> {
        UiRef::try_from(format!("n{index}"))
    }

    pub fn index(&self) -> u32 {
        self.0[1..].parse().unwrap_or(0)
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }
}

fn digits_after_n(s: &str) -> Option<&str> {
    let rest = s.strip_prefix('n')?;
    (!rest.is_empty() && rest.bytes().all(|b| b.is_ascii_digit())).then_some(rest)
}

impl TryFrom<String> for UiRef {
    type Error = UiParseError;

    fn try_from(value: String) -> Result<Self, Self::Error> {
        match digits_after_n(&value) {
            Some(digits) if digits.len() <= MAX_REF_DIGITS => Ok(UiRef(value)),
            _ => Err(UiParseError::Ref(value)),
        }
    }
}

impl From<UiRef> for String {
    fn from(value: UiRef) -> Self {
        value.0
    }
}

impl fmt::Display for UiRef {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(try_from = "String", into = "String")]
pub struct UiAgentId(String);

impl UiAgentId {
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

fn valid_id(s: &str) -> bool {
    let (head, tail) = match s.split_once(':') {
        Some((head, tail)) => (head, Some(tail)),
        None => (s, None),
    };
    let mut chars = head.chars();
    let head_ok = chars.next().is_some_and(|c| c.is_ascii_lowercase())
        && head.len() <= MAX_ID_HEAD
        && chars.all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || "_.-".contains(c));
    let tail_ok = tail.is_none_or(|t| {
        (1..=MAX_ID_TAIL).contains(&t.len())
            && t.chars()
                .all(|c| c.is_ascii_alphanumeric() || "_.-".contains(c))
    });
    head_ok && tail_ok
}

impl TryFrom<String> for UiAgentId {
    type Error = UiParseError;

    fn try_from(value: String) -> Result<Self, Self::Error> {
        if valid_id(&value) {
            Ok(UiAgentId(value))
        } else {
            Err(UiParseError::Id(value))
        }
    }
}

impl From<UiAgentId> for String {
    fn from(value: UiAgentId) -> Self {
        value.0
    }
}

impl fmt::Display for UiAgentId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum UiRegion {
    TitleBar,
    Sessions,
    Transcript,
    Composer,
    Heads,
    StatusBar,
    Ide,
    Explorer,
    Editor,
    BottomPanel,
    Browser,
    Dialog,
}

impl UiRegion {
    pub const ALL: [UiRegion; 12] = [
        UiRegion::TitleBar,
        UiRegion::Sessions,
        UiRegion::Transcript,
        UiRegion::Composer,
        UiRegion::Heads,
        UiRegion::StatusBar,
        UiRegion::Ide,
        UiRegion::Explorer,
        UiRegion::Editor,
        UiRegion::BottomPanel,
        UiRegion::Browser,
        UiRegion::Dialog,
    ];

    pub fn as_str(self) -> &'static str {
        match self {
            UiRegion::TitleBar => "title_bar",
            UiRegion::Sessions => "sessions",
            UiRegion::Transcript => "transcript",
            UiRegion::Composer => "composer",
            UiRegion::Heads => "heads",
            UiRegion::StatusBar => "status_bar",
            UiRegion::Ide => "ide",
            UiRegion::Explorer => "explorer",
            UiRegion::Editor => "editor",
            UiRegion::BottomPanel => "bottom_panel",
            UiRegion::Browser => "browser",
            UiRegion::Dialog => "dialog",
        }
    }

    pub fn parse(s: &str) -> Option<UiRegion> {
        UiRegion::ALL.into_iter().find(|r| r.as_str() == s)
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(try_from = "String", into = "String")]
pub enum UiTarget {
    Ref(UiRef),
    Id(UiAgentId),
    Region(UiRegion),
}

impl FromStr for UiTarget {
    type Err = UiParseError;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        if let Some(region) = UiRegion::parse(s) {
            return Ok(UiTarget::Region(region));
        }
        if digits_after_n(s).is_some() {
            return UiRef::try_from(s.to_owned()).map(UiTarget::Ref);
        }
        UiAgentId::try_from(s.to_owned()).map(UiTarget::Id)
    }
}

impl TryFrom<String> for UiTarget {
    type Error = UiParseError;

    fn try_from(value: String) -> Result<Self, Self::Error> {
        value.parse()
    }
}

impl From<UiTarget> for String {
    fn from(value: UiTarget) -> Self {
        value.to_string()
    }
}

impl fmt::Display for UiTarget {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            UiTarget::Ref(r) => r.fmt(f),
            UiTarget::Id(id) => id.fmt(f),
            UiTarget::Region(region) => f.write_str(region.as_str()),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum UiCondition {
    Exists(UiTarget),
    Gone(UiTarget),
    Enabled(UiTarget),
    Disabled(UiTarget),
    Focused(UiTarget),
    Selected(UiTarget),
    TextVisible(String),
}

impl fmt::Display for UiCondition {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            UiCondition::Exists(t) => write!(f, "{t} exists"),
            UiCondition::Gone(t) => write!(f, "{t} is gone"),
            UiCondition::Enabled(t) => write!(f, "{t} is enabled"),
            UiCondition::Disabled(t) => write!(f, "{t} is disabled"),
            UiCondition::Focused(t) => write!(f, "{t} is focused"),
            UiCondition::Selected(t) => write!(f, "{t} is selected"),
            UiCondition::TextVisible(text) => write!(f, "text `{text}` is visible"),
        }
    }
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct UiMods {
    #[serde(default)]
    pub ctrl: bool,
    #[serde(default)]
    pub shift: bool,
    #[serde(default)]
    pub alt: bool,
    #[serde(default)]
    pub command: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "ui", rename_all = "snake_case")]
pub enum UiRequest {
    Snapshot {
        root: Option<UiTarget>,
        depth: Option<u8>,
        #[serde(default)]
        interactive_only: bool,
    },
    Click {
        target: UiTarget,
        #[serde(default)]
        double: bool,
        #[serde(default)]
        secondary: bool,
    },
    Type {
        target: Option<UiTarget>,
        text: String,
        #[serde(default)]
        submit: bool,
    },
    Key {
        key: String,
        #[serde(default)]
        mods: UiMods,
    },
    Scroll {
        target: Option<UiTarget>,
        lines: i16,
    },
    WaitFor {
        condition: UiCondition,
        timeout_s: u8,
    },
    Assert {
        condition: UiCondition,
    },
    Screenshot {
        region: Option<UiTarget>,
    },
}

impl UiRequest {
    pub fn validate(&self) -> Result<(), UiError> {
        match self {
            UiRequest::Type { text, .. } if text.chars().count() > MAX_TYPED_TEXT => Err(
                UiError::Bad(format!("text is longer than {MAX_TYPED_TEXT} characters")),
            ),
            UiRequest::Key { key, .. } if key.trim().is_empty() => {
                Err(UiError::Bad("key is empty".into()))
            }
            UiRequest::WaitFor { timeout_s, .. } if *timeout_s > MAX_WAIT_S => Err(UiError::Bad(
                format!("timeout_s is above {MAX_WAIT_S}; wait again instead"),
            )),
            UiRequest::Scroll { lines: 0, .. } => Err(UiError::Bad("lines is 0".into())),
            UiRequest::Snapshot { .. }
            | UiRequest::Click { .. }
            | UiRequest::Type { .. }
            | UiRequest::Key { .. }
            | UiRequest::Scroll { .. }
            | UiRequest::WaitFor { .. }
            | UiRequest::Assert { .. }
            | UiRequest::Screenshot { .. } => Ok(()),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct UiCall {
    pub project: Option<ProjectId>,
    pub request: UiRequest,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "hit", rename_all = "snake_case")]
pub enum Hit {
    Target,
    Other { wanted: String, got: String },
    Nothing { wanted: String },
    Dragged { wanted: String, by: String },
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ActReport {
    pub hit: Hit,
    pub focus: Option<String>,
    pub changes: Vec<String>,
    pub more_changes: u32,
    pub notices: Vec<String>,
    pub declared: Option<String>,
    pub ran: Vec<String>,
    pub settled: bool,
    pub settled_ms: u32,
}

fn png_to_base64<S: Serializer>(png: &[u8], serializer: S) -> Result<S::Ok, S::Error> {
    use base64::Engine;
    serializer.serialize_str(&base64::engine::general_purpose::STANDARD.encode(png))
}

fn png_from_base64<'de, D: Deserializer<'de>>(deserializer: D) -> Result<Vec<u8>, D::Error> {
    use base64::Engine;
    let text = String::deserialize(deserializer)?;
    base64::engine::general_purpose::STANDARD
        .decode(text)
        .map_err(serde::de::Error::custom)
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "ui_reply", rename_all = "snake_case")]
pub enum UiReply {
    Snapshot {
        text: String,
        generation: u64,
    },
    Acted(ActReport),
    Waited {
        met: bool,
        observed: String,
    },
    Asserted {
        passed: bool,
        actual: String,
    },
    Shot {
        #[serde(serialize_with = "png_to_base64", deserialize_with = "png_from_base64")]
        png: Vec<u8>,
        width: u32,
        height: u32,
    },
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, thiserror::Error)]
#[serde(tag = "ui_error", content = "detail", rename_all = "snake_case")]
#[error("{}", self.to_text())]
pub enum UiError {
    NoWindow,
    OtherProject {
        window: Option<ProjectId>,
    },
    StaleRef {
        reference: String,
    },
    NotFound {
        target: String,
        near: Vec<String>,
    },
    Protected {
        what: String,
    },
    Disabled {
        what: String,
        reason: Option<String>,
    },
    CoveredByWebView {
        what: String,
    },
    NotVisible,
    TakenOver,
    Busy,
    NotAllowed(String),
    Timeout {
        waited_ms: u32,
    },
    Unavailable(String),
    Bad(String),
}

impl UiError {
    pub fn to_text(&self) -> String {
        match self {
            UiError::NoWindow => "no_window: the Forge window is not open. Open Forge to use forge_ui tools.".into(),
            UiError::OtherProject { window } => {
                let shown = window.map_or("no project".to_owned(), |p| format!("project {}", p.0));
                format!("other_project: the Forge window shows {shown}, not this session's project. Switch the window to this project, then retry.")
            }
            UiError::StaleRef { reference } => format!("stale_ref: {reference} is from an older snapshot. Call forge_ui_snapshot again and use the new refs."),
            UiError::NotFound { target, near } => {
                let mut text = format!("not_found: nothing matches `{target}`.");
                if !near.is_empty() {
                    text.push_str(&format!(" Closest: {}.", near.join(", ")));
                }
                text.push_str(" Call forge_ui_snapshot to list what is on screen.");
                text
            }
            UiError::Protected { what } => format!("protected: `{what}` is a protected control (window, approval or security). Ask the person to use it."),
            UiError::Disabled { what, reason } => {
                let why = reason.as_deref().map_or(String::new(), |r| format!(": {r}"));
                format!("disabled: `{what}` is disabled{why}. Fix the cause or pick another control.")
            }
            UiError::CoveredByWebView { what } => format!("covered_by_webview: `{what}` is under a web view, so a click would land on the page. Use the browser tools for page content."),
            UiError::NotVisible => "not_visible: Forge did not answer; it may be minimised. Ask the person to restore the window, then retry.".into(),
            UiError::TakenOver => "taken_over: the person used the mouse or keyboard, so the agent stopped driving. Ask before you continue.".into(),
            UiError::Busy => "busy: another forge_ui call is still running. Wait for it to finish, then retry.".into(),
            UiError::NotAllowed(why) => format!("not_allowed: {why}"),
            UiError::Timeout { waited_ms } => format!("timeout: the condition was not met after {waited_ms} ms. Take a snapshot to see the current state."),
            UiError::Unavailable(why) => format!("unavailable: {why}"),
            UiError::Bad(why) => format!("bad_input: {why}"),
        }
    }
}

pub fn ui_allows(access: UiAccess, req: &UiRequest) -> bool {
    match (access, req) {
        (UiAccess::None, _) => false,
        (
            UiAccess::Read | UiAccess::Drive,
            UiRequest::Snapshot { .. }
            | UiRequest::WaitFor { .. }
            | UiRequest::Assert { .. }
            | UiRequest::Screenshot { .. },
        ) => true,
        (
            UiAccess::Drive,
            UiRequest::Click { .. }
            | UiRequest::Type { .. }
            | UiRequest::Key { .. }
            | UiRequest::Scroll { .. },
        ) => true,
        (
            UiAccess::Read,
            UiRequest::Click { .. }
            | UiRequest::Type { .. }
            | UiRequest::Key { .. }
            | UiRequest::Scroll { .. },
        ) => false,
    }
}

fn mods_prefix(mods: &UiMods) -> String {
    [
        (mods.ctrl, "ctrl+"),
        (mods.shift, "shift+"),
        (mods.alt, "alt+"),
        (mods.command, "cmd+"),
    ]
    .into_iter()
    .filter(|(on, _)| *on)
    .map(|(_, name)| name)
    .collect()
}

pub fn describe(req: &UiRequest) -> (&'static str, String) {
    match req {
        UiRequest::Snapshot { root, .. } => (
            "forge_ui_snapshot",
            root.as_ref()
                .map_or("snapshot of the window".to_owned(), |r| {
                    format!("snapshot of {r}")
                }),
        ),
        UiRequest::Click {
            target,
            double,
            secondary,
        } => {
            let verb = match (double, secondary) {
                (true, _) => "double-click",
                (false, true) => "right-click",
                (false, false) => "click",
            };
            ("forge_ui_click", format!("{verb} {target}"))
        }
        UiRequest::Type { target, text, .. } => (
            "forge_ui_type",
            match target {
                Some(t) => format!("type {} characters into {t}", text.chars().count()),
                None => format!("type {} characters", text.chars().count()),
            },
        ),
        UiRequest::Key { key, mods } => {
            ("forge_ui_key", format!("press {}{key}", mods_prefix(mods)))
        }
        UiRequest::Scroll { target, lines } => (
            "forge_ui_scroll",
            match target {
                Some(t) => format!("scroll {t} by {lines} lines"),
                None => format!("scroll by {lines} lines"),
            },
        ),
        UiRequest::WaitFor { condition, .. } => {
            ("forge_ui_wait_for", format!("wait until {condition}"))
        }
        UiRequest::Assert { condition } => ("forge_ui_assert", format!("check that {condition}")),
        UiRequest::Screenshot { region } => (
            "forge_ui_screenshot",
            region
                .as_ref()
                .map_or("screenshot of the window".to_owned(), |r| {
                    format!("screenshot of {r}")
                }),
        ),
    }
}
