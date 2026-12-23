use std::sync::Arc;
use std::sync::atomic::{AtomicU8, Ordering};
use std::time::Duration;

use windows::Foundation::TypedEventHandler;
use windows::Media::Core::MediaSource;
use windows::Media::Devices::{AudioDeviceRole, MediaDevice};
use windows::Media::Playback::{
    IMediaPlaybackSource, MediaPlaybackState, MediaPlayer, MediaPlayerFailedEventArgs,
};
use windows::Media::SpeechSynthesis::{
    SpeechAppendedSilence, SpeechSynthesisStream, SpeechSynthesizer, VoiceInformation,
};
use windows::Storage::Streams::DataReader;
use windows::core::{HRESULT, HSTRING, IInspectable};
use windows_future::{AsyncStatus, IAsyncOperation};

use crate::apartment::Apartment;
use crate::loudness::curve;
use crate::speaker::VoiceInfo;
use crate::voices::SystemVoice;
use crate::worker::{Clip, Engine, Progress, VoiceFault};

const PLAYING: u8 = 0;
const ENDED: u8 = 1;
const FAILED: u8 = 2;
const CLASS_NOT_REGISTERED: HRESULT = HRESULT(0x8004_0154_u32 as i32);
const MODULE_NOT_FOUND: HRESULT = HRESULT(0x8007_007E_u32 as i32);
const LARGEST_SOUND: u64 = 64 * 1024 * 1024;

impl From<windows::core::Error> for VoiceFault {
    fn from(err: windows::core::Error) -> Self {
        match err.code() {
            CLASS_NOT_REGISTERED | MODULE_NOT_FOUND => Self::NoMediaParts,
            code => {
                let said = err.message();
                Self::Engine(if said.is_empty() {
                    format!("Windows error {:#010x}", code.0)
                } else {
                    said
                })
            }
        }
    }
}

struct Current {
    source: MediaSource,
    outcome: Arc<AtomicU8>,
    ended: i64,
    failed: i64,
}

pub(crate) struct WindowsEngine {
    synthesizer: SpeechSynthesizer,
    installed: Vec<VoiceInformation>,
    player: MediaPlayer,
    preparing: Option<IAsyncOperation<SpeechSynthesisStream>>,
    current: Option<Current>,
    _apartment: Apartment,
}

impl WindowsEngine {
    pub fn open(muted: bool) -> Result<Self, VoiceFault> {
        let apartment = Apartment::enter()
            .ok_or_else(|| VoiceFault::Engine("Windows refused the voice thread".to_owned()))?;
        let installed: Vec<VoiceInformation> =
            SpeechSynthesizer::AllVoices()?.into_iter().collect();
        if installed.is_empty() {
            return Err(VoiceFault::NoVoice);
        }
        let player = MediaPlayer::new()?;
        player.SetAutoPlay(false)?;
        player.CommandManager()?.SetIsEnabled(false)?;
        player.SetRealTimePlayback(true)?;
        if muted {
            player.SetIsMuted(true)?;
            player.SetVolume(0.0)?;
        }
        let synthesizer = SpeechSynthesizer::new()?;
        let _ = synthesizer
            .Options()
            .and_then(|options| options.SetAppendedSilence(SpeechAppendedSilence::Min));
        Ok(Self {
            synthesizer,
            installed,
            player,
            preparing: None,
            current: None,
            _apartment: apartment,
        })
    }

    fn start(&self, sound: &SpeechSynthesisStream) -> windows::core::Result<Current> {
        sound.Seek(0)?;
        let source = MediaSource::CreateFromStream(sound, &sound.ContentType()?)?;
        let outcome = Arc::new(AtomicU8::new(PLAYING));
        let on_end = Arc::clone(&outcome);
        let ended =
            self.player
                .MediaEnded(&TypedEventHandler::<MediaPlayer, IInspectable>::new(
                    move |_, _| {
                        let _ = on_end.compare_exchange(
                            PLAYING,
                            ENDED,
                            Ordering::Relaxed,
                            Ordering::Relaxed,
                        );
                        Ok(())
                    },
                ))?;
        let on_failure = Arc::clone(&outcome);
        let failed = self.player.MediaFailed(&TypedEventHandler::<
            MediaPlayer,
            MediaPlayerFailedEventArgs,
        >::new(move |_, _| {
            on_failure.store(FAILED, Ordering::Relaxed);
            Ok(())
        }))?;
        let current = Current {
            source,
            outcome,
            ended,
            failed,
        };
        let begun = self
            .player
            .SetSource(&current.source)
            .and_then(|()| self.player.Play());
        if let Err(err) = begun {
            self.finish(&current);
            return Err(err);
        }
        Ok(current)
    }

    fn finish(&self, current: &Current) {
        let _ = self.player.Pause();
        let _ = self.player.RemoveMediaEnded(current.ended);
        let _ = self.player.RemoveMediaFailed(current.failed);
        let _ = self.player.SetSource(None::<&IMediaPlaybackSource>);
        let _ = current.source.Close();
    }

    fn place(&self) -> windows::core::Result<Progress> {
        let session = self.player.PlaybackSession()?;
        let ticks = u64::try_from(session.Position()?.Duration).unwrap_or(0);
        Ok(
            if ticks == 0 || session.PlaybackState()? == MediaPlaybackState::Opening {
                Progress::Opening
            } else {
                Progress::At(Duration::from_nanos(ticks.saturating_mul(100)))
            },
        )
    }
}

fn has_output() -> bool {
    MediaDevice::GetDefaultAudioRenderId(AudioDeviceRole::Default).is_ok_and(|id| !id.is_empty())
}

fn describe(voice: &VoiceInformation) -> windows::core::Result<VoiceInfo> {
    Ok(VoiceInfo {
        id: voice.Id()?.to_string(),
        name: voice.DisplayName()?.to_string(),
        language: voice.Language()?.to_string(),
    })
}

fn bytes(sound: &SpeechSynthesisStream) -> Result<Vec<u8>, VoiceFault> {
    let size = sound.Size()?;
    if size > LARGEST_SOUND {
        return Err(VoiceFault::Engine("the sentence is too long".to_owned()));
    }
    let reader = DataReader::CreateDataReader(&sound.GetInputStreamAt(0)?)?;
    let read = reader.LoadAsync(size as u32)?.join()?;
    let mut wav = vec![0; read as usize];
    reader.ReadBytes(&mut wav)?;
    Ok(wav)
}

impl Engine for WindowsEngine {
    type Sound = SpeechSynthesisStream;

    fn voices(&self) -> Vec<VoiceInfo> {
        self.installed
            .iter()
            .filter_map(|voice| describe(voice).ok())
            .collect()
    }

    fn system_voice(&self) -> SystemVoice {
        let voice = SpeechSynthesizer::DefaultVoice().and_then(|voice| describe(&voice));
        voice.map_or_else(
            |_| SystemVoice::default(),
            |voice| SystemVoice {
                id: Some(voice.id),
                language: Some(voice.language),
            },
        )
    }

    fn choose(&mut self, voice: Option<&VoiceInfo>, rate_pct: u16) -> Result<(), VoiceFault> {
        if let Some(wanted) = voice {
            let found = self
                .installed
                .iter()
                .find(|known| known.Id().is_ok_and(|id| id == wanted.id.as_str()));
            if let Some(found) = found {
                self.synthesizer.SetVoice(found)?;
            }
        }
        let options = self.synthesizer.Options()?;
        options.SetSpeakingRate(f64::from(rate_pct) / 100.0)?;
        Ok(())
    }

    fn prepare(&mut self, text: &str) -> Result<(), VoiceFault> {
        self.cancel();
        let text = HSTRING::from(text);
        self.preparing = Some(self.synthesizer.SynthesizeTextToStreamAsync(&text)?);
        Ok(())
    }

    fn prepared(&mut self) -> Option<Result<Clip<Self::Sound>, VoiceFault>> {
        let work = self.preparing.as_ref()?;
        match work.Status() {
            Ok(AsyncStatus::Started) => return None,
            Ok(_) => {}
            Err(err) => return Some(Err(err.into())),
        }
        let work = self.preparing.take()?;
        Some((|| {
            let sound = work.GetResults()?;
            let loudness = curve(&bytes(&sound)?).ok_or_else(|| {
                VoiceFault::Engine("the voice gave no sound for a sentence".to_owned())
            })?;
            Ok(Clip { sound, loudness })
        })())
    }

    fn cancel(&mut self) {
        if let Some(work) = self.preparing.take() {
            let _ = work.Cancel();
        }
    }

    fn play(&mut self, sound: Self::Sound) -> Result<(), VoiceFault> {
        self.silence();
        if !has_output() {
            return Err(VoiceFault::NoOutput);
        }
        self.current = Some(self.start(&sound)?);
        Ok(())
    }

    fn progress(&mut self) -> Progress {
        let Some(current) = &self.current else {
            return Progress::Ended;
        };
        match current.outcome.load(Ordering::Relaxed) {
            ENDED => Progress::Ended,
            FAILED if has_output() => {
                Progress::Failed(VoiceFault::Engine("Windows could not play it".to_owned()))
            }
            FAILED => Progress::Failed(VoiceFault::NoOutput),
            _ => self
                .place()
                .unwrap_or_else(|err| Progress::Failed(err.into())),
        }
    }

    fn silence(&mut self) {
        if let Some(current) = self.current.take() {
            self.finish(&current);
        }
    }
}

impl Drop for WindowsEngine {
    fn drop(&mut self) {
        self.cancel();
        self.silence();
        let _ = self.player.Close();
        let _ = self.synthesizer.Close();
    }
}
