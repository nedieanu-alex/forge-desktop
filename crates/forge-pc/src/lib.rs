mod awake;
mod fake;
#[cfg(not(windows))]
mod off;
mod rules;
mod types;
#[cfg(windows)]
mod win;
mod words;
#[cfg(any(windows, test))]
mod worker;

use std::sync::Arc;

pub use awake::Awake;
pub use fake::{FakeControl, FakePc};
pub use rules::{TEXT_MAX_CHARS, app_refusal, is_secret, language_refusal, step_refusal};
pub use types::{
    Can, Elevation, PcApp, PcAppId, PcControl, PcDriver, PcError, PcLook, PcPlace, PcRef, PcStep,
    PcTree, Role,
};

pub const MAX_ROWS: usize = 200;
pub const LABEL_CHARS: usize = 300;
pub const VALUE_CHARS: usize = 100_000;

pub fn system_driver() -> Arc<dyn PcDriver> {
    #[cfg(windows)]
    {
        Arc::new(win::WindowsPc::new())
    }
    #[cfg(not(windows))]
    {
        Arc::new(off::Unavailable)
    }
}

pub fn supported() -> bool {
    cfg!(windows)
}
