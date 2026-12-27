use std::path::PathBuf;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use serde::{Deserialize, Serialize};

use crate::worker::{Limits, Remote};

pub const QUEUE_LIMIT: usize = 32;
pub const MIN_RATE_PCT: u16 = 60;
pub const MAX_RATE_PCT: u16 = 180;

pub(crate) type Wake = Arc<dyn Fn() + Send + Sync>;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct VoiceInfo {
    pub id: String,
    pub name: String,
    pub language: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VoiceChoice {
    pub id: Option<String>,
    pub rate_pct: u16,
}

impl Default for VoiceChoice {
    fn default() -> Self {
        Self {
            id: None,
            rate_pct: 100,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum VoiceState {
    Starting,
    Ready,
    Speaking,
    Unavailable(String),
}

pub trait Speaker: Send {
    fn say(&mut self, sentence: String);
    fn stop(&mut self);
    fn choose(&mut self, choice: VoiceChoice);
    fn voices(&self) -> Vec<VoiceInfo>;
    fn state(&self) -> VoiceState;
    fn level(&self) -> f32;
}

pub fn system(tmp: PathBuf, wake: Arc<dyn Fn() + Send + Sync>) -> Box<dyn Speaker> {
    open(tmp, wake, false)
}

pub fn system_muted(tmp: PathBuf, wake: Arc<dyn Fn() + Send + Sync>) -> Box<dyn Speaker> {
    open(tmp, wake, true)
}

#[cfg(windows)]
fn open(_tmp: PathBuf, wake: Wake, muted: bool) -> Box<dyn Speaker> {
    let engine = move || crate::win::WindowsEngine::open(muted);
    Box::new(Remote::start(engine, wake, Limits::default()))
}

#[cfg(target_os = "macos")]
fn open(tmp: PathBuf, wake: Wake, muted: bool) -> Box<dyn Speaker> {
    let engine = move || crate::mac::MacEngine::open(&tmp, muted);
    Box::new(Remote::start(engine, wake, Limits::default()))
}

#[cfg(target_os = "linux")]
fn open(tmp: PathBuf, wake: Wake, muted: bool) -> Box<dyn Speaker> {
    let engine = move || crate::linux::LinuxEngine::open(&tmp, muted);
    Box::new(Remote::start(engine, wake, Limits::default()))
}

#[cfg(not(any(windows, target_os = "macos", target_os = "linux")))]
fn open(_tmp: PathBuf, wake: Wake, _muted: bool) -> Box<dyn Speaker> {
    let engine = || Err::<crate::worker::NoEngine, _>(crate::worker::VoiceFault::OtherSystem);
    Box::new(Remote::start(engine, wake, Limits::default()))
}

#[derive(Debug, Clone)]
struct Record {
    said: Vec<String>,
    stops: usize,
    choice: VoiceChoice,
    voices: Vec<VoiceInfo>,
    state: VoiceState,
    level: f32,
}

#[derive(Debug, Clone)]
pub struct FakeSpeaker(Arc<Mutex<Record>>);

impl Default for FakeSpeaker {
    fn default() -> Self {
        Self(Arc::new(Mutex::new(Record {
            said: Vec::new(),
            stops: 0,
            choice: VoiceChoice::default(),
            voices: vec![VoiceInfo {
                id: "fake".to_owned(),
                name: "Fake".to_owned(),
                language: "en-US".to_owned(),
            }],
            state: VoiceState::Ready,
            level: 0.0,
        })))
    }
}

impl FakeSpeaker {
    pub fn new() -> Self {
        Self::default()
    }

    fn record(&self) -> MutexGuard<'_, Record> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }

    pub fn said(&self) -> Vec<String> {
        self.record().said.clone()
    }

    pub fn stops(&self) -> usize {
        self.record().stops
    }

    pub fn choice(&self) -> VoiceChoice {
        self.record().choice.clone()
    }

    pub fn set_voices(&self, voices: Vec<VoiceInfo>) {
        self.record().voices = voices;
    }

    pub fn set_state(&self, state: VoiceState) {
        self.record().state = state;
    }

    pub fn set_level(&self, level: f32) {
        self.record().level = level;
    }
}

impl Speaker for FakeSpeaker {
    fn say(&mut self, sentence: String) {
        self.record().said.push(sentence);
    }

    fn stop(&mut self) {
        let mut record = self.record();
        record.stops += 1;
        record.level = 0.0;
        if record.state == VoiceState::Speaking {
            record.state = VoiceState::Ready;
        }
    }

    fn choose(&mut self, choice: VoiceChoice) {
        self.record().choice = choice;
    }

    fn voices(&self) -> Vec<VoiceInfo> {
        self.record().voices.clone()
    }

    fn state(&self) -> VoiceState {
        self.record().state.clone()
    }

    fn level(&self) -> f32 {
        self.record().level
    }
}
