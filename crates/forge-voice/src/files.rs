use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

static NEXT: AtomicU64 = AtomicU64::new(1);

#[derive(Debug)]
pub(crate) struct SoundFile(PathBuf);

impl SoundFile {
    pub fn next(folder: &Path) -> Self {
        let number = NEXT.fetch_add(1, Ordering::Relaxed);
        Self(folder.join(format!("voice-{}-{number}.wav", std::process::id())))
    }

    pub fn path(&self) -> &Path {
        &self.0
    }
}

impl Drop for SoundFile {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.0);
    }
}

fn owner(name: &str) -> Option<u32> {
    let (pid, number) = name
        .strip_prefix("voice-")?
        .strip_suffix(".wav")?
        .split_once('-')?;
    number.parse::<u64>().ok()?;
    pid.parse().ok()
}

pub(crate) fn remove_leftovers(folder: &Path, alive: impl Fn(u32) -> bool) {
    let Ok(entries) = std::fs::read_dir(folder) else {
        return;
    };
    for entry in entries.flatten() {
        let dead = entry
            .file_name()
            .to_str()
            .and_then(owner)
            .is_some_and(|pid| pid != std::process::id() && !alive(pid));
        if dead {
            let _ = std::fs::remove_file(entry.path());
        }
    }
}
