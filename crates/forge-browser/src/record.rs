use std::io;
use std::path::{Path, PathBuf};

use forge_core::browser::{BrowserStep, FrameBytes, TabId};
use forge_core::now_ms;

const MAX_FRAMES: usize = 500;
const MAX_BYTES: u64 = 150 * 1024 * 1024;
const MIN_FRAME_MS: i64 = 250;

#[derive(Debug)]
pub(crate) struct Recorder {
    dir: PathBuf,
    frames: usize,
    bytes: u64,
    last_at_ms: i64,
    last_frame: Option<Vec<u8>>,
}

impl Recorder {
    /// Start a recording inside the project's browser folder.
    pub(crate) fn start(project_root: &Path, tab: TabId) -> io::Result<Self> {
        let dir = project_root
            .join(".forge")
            .join("browser")
            .join("recordings")
            .join(format!("{}-{}", tab.0, now_ms()));
        std::fs::create_dir_all(&dir)?;
        Ok(Recorder {
            dir,
            frames: 0,
            bytes: 0,
            last_at_ms: 0,
            last_frame: None,
        })
    }

    pub(crate) fn record_frame(&mut self, jpeg: &FrameBytes) -> io::Result<bool> {
        if self.frames >= MAX_FRAMES || self.bytes >= MAX_BYTES {
            return Ok(false);
        }
        let now = now_ms();
        let bytes = jpeg.as_slice();
        if self.last_frame.as_deref() == Some(bytes) || now - self.last_at_ms < MIN_FRAME_MS {
            return Ok(false);
        }
        let path = self.dir.join(format!("{:04}.jpg", self.frames));
        std::fs::write(path, bytes)?;
        self.frames = self.frames.saturating_add(1);
        self.bytes = self
            .bytes
            .saturating_add(u64::try_from(bytes.len()).unwrap_or(u64::MAX));
        self.last_at_ms = now;
        self.last_frame = Some(bytes.to_vec());
        Ok(true)
    }

    /// Finish the recording by writing the step ledger.
    pub(crate) fn finish(self, steps: &[BrowserStep]) -> io::Result<PathBuf> {
        let json = serde_json::to_vec_pretty(steps).map_err(io::Error::other)?;
        std::fs::write(self.dir.join("steps.json"), json)?;
        Ok(self.dir)
    }
}
