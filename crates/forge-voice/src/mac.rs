use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Child, Stdio};
use std::time::{Duration, Instant};

use forge_paths::DataDir;
use forge_paths::fence::ProcessFence;

use crate::files::{SoundFile, remove_leftovers};
use crate::loudness::curve;
use crate::say_list::{parse, plain, words_per_minute};
use crate::speaker::VoiceInfo;
use crate::voices::SystemVoice;
use crate::worker::{Clip, Engine, Progress, VoiceFault};

const SAY: &str = "/usr/bin/say";
const PLAY: &str = "/usr/bin/afplay";
const DEFAULTS: &str = "/usr/bin/defaults";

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
    player: Running,
    since: Instant,
    sound: Sound,
}

pub(crate) struct MacEngine {
    fence: ProcessFence,
    folder: PathBuf,
    muted: bool,
    installed: Vec<VoiceInfo>,
    language: Option<String>,
    voice: Option<String>,
    rate_pct: u16,
    preparing: Option<(Running, SoundFile)>,
    current: Option<Current>,
}

fn broken(err: impl std::fmt::Display) -> VoiceFault {
    VoiceFault::Engine(err.to_string())
}

fn printed(fence: &ProcessFence, program: &str, args: &[&str]) -> Result<String, VoiceFault> {
    let output = fence
        .command(program)
        .args(args)
        .stdin(Stdio::null())
        .output()
        .map_err(broken)?;
    Ok(String::from_utf8_lossy(&output.stdout).into_owned())
}

impl MacEngine {
    pub fn open(folder: &Path, muted: bool) -> Result<Self, VoiceFault> {
        let data = DataDir::from_flag(folder).map_err(broken)?;
        let fence = ProcessFence::for_data(&data).map_err(broken)?;
        remove_leftovers(data.root(), forge_paths::os::process_alive);
        let installed = parse(&printed(&fence, SAY, &["-v", "?"])?);
        let language = printed(&fence, DEFAULTS, &["read", "-g", "AppleLocale"])
            .ok()
            .map(|locale| locale.trim().to_owned())
            .filter(|locale| !locale.is_empty());
        Ok(Self {
            fence,
            folder: data.root().to_path_buf(),
            muted,
            installed,
            language,
            voice: None,
            rate_pct: 100,
            preparing: None,
            current: None,
        })
    }
}

impl Engine for MacEngine {
    type Sound = Sound;

    fn voices(&self) -> Vec<VoiceInfo> {
        self.installed.clone()
    }

    fn system_voice(&self) -> SystemVoice {
        SystemVoice {
            id: None,
            language: self.language.clone(),
        }
    }

    fn choose(&mut self, voice: Option<&VoiceInfo>, rate_pct: u16) -> Result<(), VoiceFault> {
        self.voice = voice.map(|voice| voice.id.clone());
        self.rate_pct = rate_pct;
        Ok(())
    }

    fn prepare(&mut self, text: &str) -> Result<(), VoiceFault> {
        self.cancel();
        let file = SoundFile::next(&self.folder);
        let mut say = self.fence.command(SAY);
        if let Some(voice) = &self.voice {
            say.arg("-v").arg(voice);
        }
        let mut child = say
            .arg("-r")
            .arg(words_per_minute(self.rate_pct).to_string())
            .arg("-o")
            .arg(file.path())
            .args(["--data-format=LEI16@22050", "-f", "-"])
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
        let mut afplay = self.fence.command(PLAY);
        if self.muted {
            afplay.args(["-v", "0"]);
        }
        let player = afplay
            .arg(sound.file.path())
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .map_err(broken)?;
        self.current = Some(Current {
            player: Running(player),
            since: Instant::now(),
            sound,
        });
        Ok(())
    }

    fn progress(&mut self) -> Progress {
        let Some(current) = &mut self.current else {
            return Progress::Ended;
        };
        match current.player.finished() {
            Some(true) => Progress::Ended,
            Some(false) => Progress::Failed(VoiceFault::NoOutput),
            None => Progress::At(current.since.elapsed().min(current.sound.length)),
        }
    }

    fn silence(&mut self) {
        self.current = None;
    }
}
