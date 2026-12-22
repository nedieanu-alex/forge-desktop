use std::collections::BTreeSet;
use std::fmt;

use serde::{Deserialize, Serialize};

use crate::UnixMs;

pub const NOT_BUILT: &str = "not built yet";

pub const PAIR_TTL_S: u64 = 120;
pub const MAX_DEVICES: u8 = 10;
pub const HOSTS_MAX: usize = 8;
pub const DEFAULT_PORT: u16 = 47630;
pub const TOKEN_DAYS_DEFAULT: u16 = 30;
pub const TOKEN_DAYS_MIN: u16 = 1;
pub const TOKEN_DAYS_MAX: u16 = 365;
pub const DEVICE_NAME_MAX: usize = 40;
pub const DEVICE_AGENT_MAX: usize = 40;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(transparent)]
pub struct DeviceId(pub i64);

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RemoteMode {
    #[default]
    Off,
    Lan,
    Tailscale,
}

impl RemoteMode {
    pub const ALL: &'static [RemoteMode] =
        &[RemoteMode::Off, RemoteMode::Lan, RemoteMode::Tailscale];

    pub fn as_str(self) -> &'static str {
        match self {
            RemoteMode::Off => "off",
            RemoteMode::Lan => "lan",
            RemoteMode::Tailscale => "tailscale",
        }
    }
}

impl std::str::FromStr for RemoteMode {
    type Err = String;

    fn from_str(text: &str) -> Result<Self, Self::Err> {
        RemoteMode::ALL
            .iter()
            .copied()
            .find(|mode| mode.as_str() == text)
            .ok_or_else(|| format!("`{text}` is not a remote mode; use off, lan or tailscale"))
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum FileAccess {
    #[default]
    None,
    Read,
    Write,
}

impl FileAccess {
    pub fn as_str(self) -> &'static str {
        match self {
            FileAccess::None => "none",
            FileAccess::Read => "read",
            FileAccess::Write => "write",
        }
    }
}

impl std::str::FromStr for FileAccess {
    type Err = String;

    fn from_str(text: &str) -> Result<Self, Self::Err> {
        [FileAccess::None, FileAccess::Read, FileAccess::Write]
            .into_iter()
            .find(|access| access.as_str() == text)
            .ok_or_else(|| format!("`{text}` is not a file access; use none, read or write"))
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Ability {
    Watch,
    Send,
    Stop,
    Seo,
    Approve,
    Terminal,
}

impl Ability {
    pub const ALL: &'static [Ability] = &[
        Ability::Watch,
        Ability::Send,
        Ability::Stop,
        Ability::Seo,
        Ability::Approve,
        Ability::Terminal,
    ];

    pub fn as_str(self) -> &'static str {
        match self {
            Ability::Watch => "watch",
            Ability::Send => "send",
            Ability::Stop => "stop",
            Ability::Seo => "seo",
            Ability::Approve => "approve",
            Ability::Terminal => "terminal",
        }
    }
}

impl fmt::Display for Ability {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

impl std::str::FromStr for Ability {
    type Err = String;

    fn from_str(text: &str) -> Result<Self, Self::Err> {
        Ability::ALL
            .iter()
            .copied()
            .find(|ability| ability.as_str() == text)
            .ok_or_else(|| format!("`{text}` is not a phone ability"))
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(transparent)]
pub struct AbilitySet(BTreeSet<Ability>);

impl AbilitySet {
    pub fn new(abilities: impl IntoIterator<Item = Ability>) -> Self {
        AbilitySet(abilities.into_iter().collect())
    }

    pub fn none() -> Self {
        AbilitySet(BTreeSet::new())
    }

    pub fn contains(&self, ability: Ability) -> bool {
        self.0.contains(&ability)
    }

    pub fn insert(&mut self, ability: Ability) -> bool {
        self.0.insert(ability)
    }

    pub fn remove(&mut self, ability: Ability) -> bool {
        self.0.remove(&ability)
    }

    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }

    pub fn len(&self) -> usize {
        self.0.len()
    }

    pub fn iter(&self) -> impl Iterator<Item = Ability> + '_ {
        self.0.iter().copied()
    }

    pub fn names(&self) -> String {
        let names: Vec<&str> = self.iter().map(Ability::as_str).collect();
        names.join(", ")
    }
}

impl Default for AbilitySet {
    fn default() -> Self {
        AbilitySet::new(crate::remote_policy::DEFAULT)
    }
}

impl FromIterator<Ability> for AbilitySet {
    fn from_iter<T: IntoIterator<Item = Ability>>(iter: T) -> Self {
        AbilitySet::new(iter)
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RemoteConfig {
    pub mode: RemoteMode,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub interface: Option<String>,
    pub hosts: Vec<String>,
    pub port: u16,
    pub abilities: AbilitySet,
    pub files: FileAccess,
    pub token_days: u16,
}

impl Default for RemoteConfig {
    fn default() -> Self {
        RemoteConfig {
            mode: RemoteMode::Off,
            interface: None,
            hosts: Vec::new(),
            port: DEFAULT_PORT,
            abilities: AbilitySet::default(),
            files: FileAccess::None,
            token_days: TOKEN_DAYS_DEFAULT,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "remote_op", rename_all = "snake_case")]
pub enum RemoteCall {
    Status,
    Settings,
    SetMode {
        mode: RemoteMode,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        interface: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        hosts: Option<Vec<String>>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        port: Option<u16>,
    },
    SetAbilities {
        abilities: AbilitySet,
        files: FileAccess,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        token_days: Option<u16>,
    },
    Pair,
    Revoke {
        device: DeviceId,
    },
    Confirm {
        pending: u64,
        allow: bool,
    },
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PendingPhone {
    pub id: u64,
    pub name: String,
    pub agent: String,
    pub asked_ms: UnixMs,
    pub expires_ms: UnixMs,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "remote_r", content = "value", rename_all = "snake_case")]
pub enum RemoteReply {
    Status(RemoteStatus),
    Settings(Box<RemoteSettings>),
    Changed(RemoteStatus),
    Pairing(PairingView),
    Revoked { device: DeviceId },
    Refused(RemoteRefusal),
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RemoteStatus {
    pub mode: RemoteMode,
    pub listening: Listening,
    pub abilities: AbilitySet,
    pub files: FileAccess,
    pub token_days: u16,
    pub devices: Vec<DeviceRow>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "state", rename_all = "snake_case")]
pub enum Listening {
    Off,
    On { tls: bool },
    Waiting { why: String },
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DeviceRow {
    pub id: DeviceId,
    pub name: String,
    pub agent: String,
    pub paired_ms: UnixMs,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_seen_ms: Option<UnixMs>,
    pub expires_ms: UnixMs,
    pub active: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NewDevice {
    pub name: String,
    pub agent: String,
    pub token_sha: String,
    pub paired_ms: UnixMs,
    pub expires_ms: UnixMs,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DeviceRecord {
    pub id: DeviceId,
    pub name: String,
    pub agent: String,
    pub token_sha: String,
    pub paired_ms: UnixMs,
    pub expires_ms: UnixMs,
    pub last_seen_ms: Option<UnixMs>,
    pub revoked_ms: Option<UnixMs>,
}

impl DeviceRecord {
    pub fn live(&self, now_ms: UnixMs) -> bool {
        self.revoked_ms.is_none() && self.expires_ms > now_ms
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RemoteSettings {
    pub config: RemoteConfig,
    pub status: RemoteStatus,
    pub interfaces: Vec<InterfaceRow>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub url: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub fingerprint: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pairing_until: Option<UnixMs>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub pending: Vec<PendingPhone>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum IfaceKind {
    Lan,
    Tailnet,
    Other,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct InterfaceRow {
    pub name: String,
    pub addrs: Vec<String>,
    pub kind: IfaceKind,
}

#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(transparent)]
pub struct PairingLinkText(String);

impl PairingLinkText {
    pub fn new(link: impl Into<String>) -> Self {
        PairingLinkText(link.into())
    }

    pub fn expose(&self) -> &str {
        &self.0
    }
}

impl fmt::Debug for PairingLinkText {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("[pairing link]")
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PairingView {
    pub link: PairingLinkText,
    pub expires_ms: UnixMs,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub fingerprint: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "refusal", rename_all = "snake_case")]
pub enum RemoteRefusal {
    NoInterface {
        mode: RemoteMode,
        valid: Vec<String>,
    },
    Several {
        valid: Vec<String>,
    },
    PublicAddress {
        interface: String,
    },
    BadHost {
        host: String,
    },
    PortBusy {
        port: u16,
    },
    TooManyDevices {
        max: u8,
    },
    PairingLocked {
        until_ms: UnixMs,
    },
    Off,
    NotFound {
        device: DeviceId,
        valid: Vec<DeviceId>,
    },
    NotYet {
        what: String,
    },
    Unavailable {
        reason: String,
    },
}

impl RemoteRefusal {
    pub fn not_built() -> Self {
        RemoteRefusal::Unavailable {
            reason: NOT_BUILT.into(),
        }
    }
}
