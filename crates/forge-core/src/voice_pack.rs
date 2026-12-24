use std::path::PathBuf;

use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum VoicePart {
    Words,
    Voice,
    Turns,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct VoicePartView {
    pub part: VoicePart,
    pub bytes: u64,
    pub have: u64,
    pub ready: bool,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "state", content = "why", rename_all = "snake_case")]
pub enum VoicePackState {
    #[default]
    Missing,
    Downloading,
    Stopped,
    Failed(String),
    Ready,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct VoicePackView {
    pub state: VoicePackState,
    pub parts: Vec<VoicePartView>,
    pub folder: PathBuf,
    pub free_bytes: Option<u64>,
}

impl VoicePackView {
    pub fn bytes(&self) -> u64 {
        self.parts.iter().map(|part| part.bytes).sum()
    }

    pub fn have(&self) -> u64 {
        self.parts.iter().map(|part| part.have).sum()
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "op", rename_all = "snake_case")]
pub enum VoicePackCall {
    Read,
    Download { folder: Option<PathBuf> },
    Stop,
    Remove,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TalkState {
    #[default]
    Off,
    On,
    Muted,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct VoiceStatus {
    pub name: String,
    pub talk: TalkState,
    pub pack: VoicePackView,
}

pub const VOICE_PACK_CHANGED: &str = "assistant.voice.changed";
