use std::path::PathBuf;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use serde::{Deserialize, Serialize};

use crate::speaker::{FakeSpeaker, Speaker, VoiceChoice, VoiceInfo, VoiceState};

pub const TALK_VERSION: u32 = 1;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Microphone {
    pub id: String,
    pub name: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "ask", rename_all = "snake_case")]
pub enum Ask {
    Start {
        version: u32,
        models: PathBuf,
        voice: String,
        microphone: Option<String>,
        audible: bool,
    },
    Listen {
        on: bool,
    },
    Microphone {
        id: Option<String>,
    },
    Voice {
        id: String,
        #[serde(default = "ordinary_rate")]
        rate_pct: u16,
    },
    Say {
        id: u64,
        text: String,
    },
    Hush,
    Bye,
}

fn ordinary_rate() -> u16 {
    100
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "tell", rename_all = "snake_case")]
pub enum Tell {
    Ready {
        version: u32,
        voices: Vec<VoiceInfo>,
    },
    Microphones {
        all: Vec<Microphone>,
    },
    Ear {
        state: Ear,
    },
    Levels {
        voice: f32,
        microphone: f32,
    },
    Hears {
        speech: Speech,
    },
    Speaking {
        id: u64,
    },
    Quiet,
    Sound {
        trouble: Option<String>,
    },
    Failed {
        why: String,
    },
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "state", content = "why", rename_all = "snake_case")]
pub enum Ear {
    #[default]
    Closed,
    Opening,
    Open,
    Trouble(String),
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "speech", content = "text", rename_all = "snake_case")]
pub enum Speech {
    Began,
    SoFar(String),
    Said(String),
    Nothing,
}

pub trait Talk: Speaker {
    fn listen(&mut self, on: bool);
    fn use_microphone(&mut self, id: Option<String>);
    fn microphones(&self) -> Vec<Microphone>;
    fn ear(&self) -> Ear;
    fn ear_level(&self) -> f32;
    fn take_speech(&mut self) -> Vec<Speech>;
    fn begun(&self) -> usize;
    fn sound_trouble(&self) -> Option<String>;
}

#[derive(Debug, Default)]
struct Heard {
    ear: Ear,
    asked: Vec<bool>,
    level: f32,
    speech: Vec<Speech>,
    microphones: Vec<Microphone>,
    microphone: Option<String>,
    begun: usize,
    sound_trouble: Option<String>,
}

#[derive(Debug, Clone, Default)]
pub struct FakeTalk {
    pub voice: FakeSpeaker,
    heard: Arc<Mutex<Heard>>,
}

impl FakeTalk {
    pub fn new() -> Self {
        Self::default()
    }

    fn heard(&self) -> MutexGuard<'_, Heard> {
        self.heard.lock().unwrap_or_else(PoisonError::into_inner)
    }

    pub fn hear(&self, speech: Speech) {
        self.heard().speech.push(speech);
    }

    pub fn set_ear(&self, ear: Ear) {
        self.heard().ear = ear;
    }

    pub fn set_ear_level(&self, level: f32) {
        self.heard().level = level;
    }

    pub fn set_microphones(&self, all: Vec<Microphone>) {
        self.heard().microphones = all;
    }

    pub fn set_begun(&self, begun: usize) {
        self.heard().begun = begun;
    }

    pub fn set_sound_trouble(&self, why: Option<String>) {
        self.heard().sound_trouble = why;
    }

    pub fn asked(&self) -> Vec<bool> {
        self.heard().asked.clone()
    }

    pub fn microphone(&self) -> Option<String> {
        self.heard().microphone.clone()
    }
}

impl Speaker for FakeTalk {
    fn say(&mut self, sentence: String) {
        self.voice.say(sentence);
    }

    fn stop(&mut self) {
        self.heard().begun = 0;
        self.voice.stop();
    }

    fn choose(&mut self, choice: VoiceChoice) {
        self.voice.choose(choice);
    }

    fn voices(&self) -> Vec<VoiceInfo> {
        self.voice.voices()
    }

    fn state(&self) -> VoiceState {
        self.voice.state()
    }

    fn level(&self) -> f32 {
        self.voice.level()
    }
}

impl Talk for FakeTalk {
    fn listen(&mut self, on: bool) {
        let mut heard = self.heard();
        heard.asked.push(on);
        heard.ear = if on { Ear::Open } else { Ear::Closed };
    }

    fn use_microphone(&mut self, id: Option<String>) {
        self.heard().microphone = id;
    }

    fn microphones(&self) -> Vec<Microphone> {
        self.heard().microphones.clone()
    }

    fn ear(&self) -> Ear {
        self.heard().ear.clone()
    }

    fn ear_level(&self) -> f32 {
        self.heard().level
    }

    fn take_speech(&mut self) -> Vec<Speech> {
        std::mem::take(&mut self.heard().speech)
    }

    fn begun(&self) -> usize {
        self.heard().begun
    }

    fn sound_trouble(&self) -> Option<String> {
        self.heard().sound_trouble.clone()
    }
}
