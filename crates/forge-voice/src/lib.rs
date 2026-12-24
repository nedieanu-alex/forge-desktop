#[cfg(windows)]
mod apartment;
#[cfg(any(target_os = "macos", test))]
mod files;
pub mod helper;
mod loudness;
#[cfg(target_os = "macos")]
mod mac;
#[cfg(any(target_os = "macos", test))]
mod say_list;
mod sentences;
mod speaker;
pub mod talk;
mod voices;
#[cfg(windows)]
mod win;
mod worker;

pub use loudness::{Loudness, curve};
pub use sentences::{REST_NOTE, SentenceFeed};
pub use speaker::{
    FakeSpeaker, MAX_RATE_PCT, MIN_RATE_PCT, QUEUE_LIMIT, Speaker, VoiceChoice, VoiceInfo,
    VoiceState, system, system_muted,
};
