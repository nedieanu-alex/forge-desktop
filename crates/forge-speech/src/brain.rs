use std::path::Path;
use std::sync::Arc;

use crate::fault::{Fault, Result};
use crate::sound::RATE;
use crate::turns::finished::FinishedModel;
use crate::turns::speech::{SpeechChance, SpeechModel, WINDOW};
use crate::voice::{Voice, VoiceModel};
use crate::words::{Listening, WordModel, without_marks};

const PUSHES_OUT: usize = RATE;

pub trait Sense: Send {
    fn speech(&mut self, window: &[f32; WINDOW]) -> f32;
    fn rest(&mut self);
}

pub trait Hears: Send {
    fn begin(&mut self) -> Result<()>;
    fn hear(&mut self, sound: &[f32]) -> Result<String>;
    fn finish(&mut self) -> Result<String>;
    fn is_finished(&mut self, sound: &[f32]) -> Result<bool>;
}

pub trait Speaks: Send {
    fn choose(&mut self, voice: &str) -> Result<()>;
    fn say(&mut self, text: &str, out: &mut (dyn FnMut(&[f32]) -> bool + Send)) -> Result<()>;
}

pub struct Brain {
    pub sense: Box<dyn Sense>,
    pub hears: Box<dyn Hears>,
    pub speaks: Box<dyn Speaks>,
}

struct Detector {
    model: Arc<SpeechModel>,
    chance: SpeechChance,
}

impl Sense for Detector {
    fn speech(&mut self, window: &[f32; WINDOW]) -> f32 {
        self.chance.hear(window)
    }

    fn rest(&mut self) {
        self.chance = SpeechChance::new(Arc::clone(&self.model));
    }
}

struct Listener {
    model: Arc<WordModel>,
    finished: FinishedModel,
    listening: Option<Listening>,
    text: String,
}

impl Hears for Listener {
    fn begin(&mut self) -> Result<()> {
        self.text.clear();
        self.listening = Some(self.model.listen()?);
        Ok(())
    }

    fn hear(&mut self, sound: &[f32]) -> Result<String> {
        if let Some(listening) = &mut self.listening {
            listening.push(sound, &mut self.text)?;
        }
        Ok(without_marks(&self.text))
    }

    fn finish(&mut self) -> Result<String> {
        let words = self.hear(&[0.0; PUSHES_OUT])?;
        match self.listening.take() {
            Some(listening) if words.trim().is_empty() => {
                Ok(without_marks(&listening.listen_closer()?))
            }
            _ => Ok(words),
        }
    }

    fn is_finished(&mut self, sound: &[f32]) -> Result<bool> {
        Ok(self.finished.chance(sound)? > 0.5)
    }
}

struct Person {
    model: VoiceModel,
    voice: Voice,
}

impl Speaks for Person {
    fn choose(&mut self, voice: &str) -> Result<()> {
        self.voice = self.model.voice(voice)?;
        Ok(())
    }

    fn say(&mut self, text: &str, out: &mut (dyn FnMut(&[f32]) -> bool + Send)) -> Result<()> {
        self.model.say(&self.voice, text, out)
    }
}

fn threads() -> usize {
    let cores = std::thread::available_parallelism().map_or(2, usize::from);
    (cores / 2).clamp(1, 4)
}

pub fn load(folder: &Path, voice: &str) -> Result<Brain> {
    xn::set_num_threads(threads());
    std::thread::scope(|scope| {
        let person = scope.spawn(|| -> Result<Person> {
            let model = VoiceModel::load(&folder.join("voice"))?;
            let voice = model.voice(voice)?;
            Ok(Person { model, voice })
        });
        let listener = scope.spawn(|| -> Result<Listener> {
            let words = "words/nemotron-3.5-asr-streaming-0.6b.q8_0.gguf";
            let mut listener = Listener {
                model: Arc::new(WordModel::load(&folder.join(words))?),
                finished: FinishedModel::load(&folder.join("turns/smart-turn-v3.2-cpu.onnx"))?,
                listening: None,
                text: String::new(),
            };
            listener.begin()?;
            listener.finish()?;
            Ok(listener)
        });
        let model = SpeechModel::load(&folder.join("turns/silero_vad_16k.safetensors"))?;
        let model = Arc::new(model);
        let stopped = |_| Fault::Thread("a model");
        let mut person = person.join().map_err(stopped).flatten()?;
        let listener = listener.join().map_err(stopped).flatten()?;
        person.say("Hi.", &mut |_: &[f32]| false)?;
        Ok(Brain {
            sense: Box::new(Detector {
                chance: SpeechChance::new(Arc::clone(&model)),
                model,
            }),
            hears: Box::new(listener),
            speaks: Box::new(person),
        })
    })
}
