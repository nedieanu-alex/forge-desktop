//! The computer's own voice on Linux: `espeak-ng` writes a sentence to a file and the desktop's
//! player plays it, so its loudness is known before it starts, as on the other systems.

use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Child, Stdio};
use std::time::{Duration, Instant};

use forge_paths::DataDir;
use forge_paths::fence::ProcessFence;

use crate::files::{SoundFile, remove_leftovers};
use crate::loudness::curve;
use crate::say_list::{plain, words_per_minute};
use crate::speaker::VoiceInfo;
use crate::voices::SystemVoice;
use crate::worker::{Clip, Engine, Progress, VoiceFault};

const VOICE: &str = "espeak-ng";
const PLAYERS: [&str; 3] = ["pw-play", "paplay", "aplay"];

/// The languages in `espeak-ng --voices`: priority, language, age and gender, name, file.
fn parse(listing: &str) -> Vec<VoiceInfo> {
    listing
        .lines()
        .skip(1)
        .filter_map(|line| {
            let mut fields = line.split_whitespace();
            let language = fields.nth(1)?;
            let name = fields.nth(1)?;
            Some(VoiceInfo {
                id: language.to_owned(),
                name: name.replace('_', " "),
                language: language.to_owned(),
            })
        })
        .collect()
}

struct Running(Child);

impl Running {
    fn finished(&mut self) -> Option<bool> {
        match self.0.try_wait() {
            Ok(None) => None,
            Ok(Some(status)) => Some(status.success()),
            Err(_) => Some(false),
        }
    }
}

impl Drop for Running {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

pub(crate) struct Sound {
    file: SoundFile,
    length: Duration,
}

struct Current {
    /// None for a muted voice, which only keeps the time.
    player: Option<Running>,
    since: Instant,
    sound: Sound,
}

pub(crate) struct LinuxEngine {
    fence: ProcessFence,
    folder: PathBuf,
    muted: bool,
    installed: Vec<VoiceInfo>,
    voice: Option<String>,
    rate_pct: u16,
    preparing: Option<(Running, SoundFile)>,
    current: Option<Current>,
}

fn broken(err: impl std::fmt::Display) -> VoiceFault {
    VoiceFault::Engine(err.to_string())
}

impl LinuxEngine {
    pub fn open(folder: &Path, muted: bool) -> Result<Self, VoiceFault> {
        let data = DataDir::from_flag(folder).map_err(broken)?;
        let fence = ProcessFence::for_data(&data).map_err(broken)?;
        remove_leftovers(data.root(), forge_paths::os::process_alive);
        let listing = fence
            .command(VOICE)
            .arg("--voices")
            .stdin(Stdio::null())
            .output()
            .map_err(|_| VoiceFault::NoVoice)?;
        Ok(Self {
            fence,
            folder: data.root().to_path_buf(),
            muted,
            installed: parse(&String::from_utf8_lossy(&listing.stdout)),
            voice: None,
            rate_pct: 100,
            preparing: None,
            current: None,
        })
    }

    fn player(&self, file: &Path) -> Result<Running, VoiceFault> {
        PLAYERS
            .iter()
            .find_map(|player| {
                self.fence
                    .command(player)
                    .arg(file)
                    .stdin(Stdio::null())
                    .stdout(Stdio::null())
                    .stderr(Stdio::null())
                    .spawn()
                    .ok()
            })
            .map(Running)
            .ok_or(VoiceFault::NoOutput)
    }
}

impl Engine for LinuxEngine {
    type Sound = Sound;

    fn voices(&self) -> Vec<VoiceInfo> {
        self.installed.clone()
    }

    fn system_voice(&self) -> SystemVoice {
        let language = std::env::var("LANG").ok().and_then(|locale| {
            let tag = locale.split('.').next()?;
            (tag.contains('_')).then(|| tag.to_owned())
        });
        SystemVoice { id: None, language }
    }

    fn choose(&mut self, voice: Option<&VoiceInfo>, rate_pct: u16) -> Result<(), VoiceFault> {
        self.voice = voice.map(|voice| voice.id.clone());
        self.rate_pct = rate_pct;
        Ok(())
    }

    fn prepare(&mut self, text: &str) -> Result<(), VoiceFault> {
        self.cancel();
        let file = SoundFile::next(&self.folder);
        let mut command = self.fence.command(VOICE);
        if let Some(voice) = &self.voice {
            command.arg("-v").arg(voice);
        }
        let mut child = command
            .arg("-s")
            .arg(words_per_minute(self.rate_pct).to_string())
            .arg("-w")
            .arg(file.path())
            .arg("--stdin")
            .stdin(Stdio::piped())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .map_err(broken)?;
        let input = child.stdin.take();
        let running = Running(child);
        if let Some(mut input) = input {
            input.write_all(plain(text).as_bytes()).map_err(broken)?;
        }
        self.preparing = Some((running, file));
        Ok(())
    }

    fn prepared(&mut self) -> Option<Result<Clip<Sound>, VoiceFault>> {
        let done = self.preparing.as_mut()?.0.finished()?;
        let (_, file) = self.preparing.take()?;
        if !done {
            return Some(Err(broken("the voice gave no sound for a sentence")));
        }
        let wav = match std::fs::read(file.path()) {
            Ok(wav) => wav,
            Err(err) => return Some(Err(broken(err))),
        };
        Some(
            curve(&wav)
                .map(|loudness| Clip {
                    sound: Sound {
                        file,
                        length: loudness.length(),
                    },
                    loudness,
                })
                .ok_or_else(|| broken("the voice gave no sound for a sentence")),
        )
    }

    fn cancel(&mut self) {
        self.preparing = None;
    }

    fn play(&mut self, sound: Sound) -> Result<(), VoiceFault> {
        self.silence();
        let player = if self.muted {
            None
        } else {
            Some(self.player(sound.file.path())?)
        };
        self.current = Some(Current {
            player,
            since: Instant::now(),
            sound,
        });
        Ok(())
    }

    fn progress(&mut self) -> Progress {
        let Some(current) = &mut self.current else {
            return Progress::Ended;
        };
        let elapsed = current.since.elapsed();
        match current.player.as_mut().map(Running::finished) {
            Some(Some(true)) => Progress::Ended,
            Some(Some(false)) => Progress::Failed(VoiceFault::NoOutput),
            None if elapsed >= current.sound.length => Progress::Ended,
            _ => Progress::At(elapsed.min(current.sound.length)),
        }
    }

    fn silence(&mut self) {
        self.current = None;
    }
}
