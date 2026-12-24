use std::collections::VecDeque;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant};

use forge_voice::talk::Microphone;

use crate::devices::{Devices, Hearing, Opened, Trouble};
use crate::mouth::Mouth;
use crate::resample::Resampler;
use crate::sound::RATE;
use crate::voice::VOICE_RATE;

const PIECE: usize = RATE / 100;
const WALLS: [(usize, f32); 9] = [
    (0, 1.0),
    (37, -0.45),
    (83, 0.38),
    (151, -0.27),
    (262, 0.2),
    (390, -0.14),
    (557, 0.1),
    (741, -0.06),
    (930, 0.04),
];

#[derive(Debug, Clone, Copy)]
pub struct Shape {
    pub rate: u32,
    pub echo: f32,
    pub delay: Duration,
    pub noise: f32,
}

impl Default for Shape {
    fn default() -> Self {
        Self {
            rate: 48_000,
            echo: 0.0,
            delay: Duration::from_millis(60),
            noise: 0.0005,
        }
    }
}

struct Inner {
    shape: Shape,
    person: VecDeque<f32>,
    mouth: Option<Arc<Mouth>>,
    hearing: Option<Hearing>,
    microphone: Option<Trouble>,
    heard: Vec<f32>,
    person_ended: Instant,
    seed: u32,
    changed: bool,
    runs: bool,
}

#[derive(Clone)]
pub struct Room(Arc<Mutex<Inner>>);

struct Closes(Box<dyn Fn()>);

impl Drop for Closes {
    fn drop(&mut self) {
        (self.0)();
    }
}

impl Room {
    pub fn new(shape: Shape) -> Self {
        Self(Arc::new(Mutex::new(Inner {
            shape,
            person: VecDeque::new(),
            mouth: None,
            hearing: None,
            microphone: None,
            heard: Vec::new(),
            person_ended: Instant::now(),
            seed: 1,
            changed: false,
            runs: false,
        })))
    }

    fn inner(&self) -> MutexGuard<'_, Inner> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }

    pub fn person_says(&self, sound: &[f32]) {
        self.inner().person.extend(sound);
    }

    pub fn person_is_quiet(&self) -> bool {
        self.inner().person.is_empty()
    }

    pub fn played(&self) -> Vec<f32> {
        self.inner().heard.clone()
    }

    pub fn person_ended(&self) -> Instant {
        self.inner().person_ended
    }

    pub fn microphone_is_open(&self) -> bool {
        self.inner().hearing.is_some()
    }

    pub fn break_microphone(&self, trouble: Option<Trouble>) {
        let mut inner = self.inner();
        inner.microphone = trouble;
        if let (Some(trouble), Some(hearing)) = (trouble, inner.hearing.take()) {
            hearing.fails(trouble);
        }
    }

    fn start(&self) -> Result<(), String> {
        let mut inner = self.inner();
        if inner.runs {
            return Ok(());
        }
        let room = self.clone();
        std::thread::Builder::new()
            .name("room".to_owned())
            .spawn(move || room.run())
            .map_err(|error| error.to_string())?;
        inner.runs = true;
        Ok(())
    }

    fn run(&self) {
        let mut played = Resampler::new(VOICE_RATE as u32, RATE as u32);
        let mut to_microphone = Resampler::new(RATE as u32, RATE as u32);
        let mut air: VecDeque<f32> = VecDeque::new();
        let mut next = Instant::now();
        loop {
            let (mouth, shape) = {
                let mut inner = self.inner();
                if inner.mouth.is_none() && inner.hearing.is_none() {
                    inner.runs = false;
                    return;
                }
                if std::mem::take(&mut inner.changed) {
                    to_microphone = Resampler::new(RATE as u32, inner.shape.rate);
                }
                (inner.mouth.clone(), inner.shape)
            };
            let mut piece = [0.0; VOICE_RATE / 100];
            if let Some(mouth) = mouth {
                mouth.take(&mut piece);
            }
            let late = shape.delay.as_millis() as usize * RATE / 1000;
            air.resize(late + 2 * PIECE + WALLS[WALLS.len() - 1].0, 0.0);
            let mut sounding = Vec::new();
            played.push(&piece, &mut sounding);
            for (i, v) in sounding.iter().enumerate() {
                for (wall, share) in WALLS {
                    air[late + wall + i] += v * share * shape.echo;
                }
            }
            let mut inner = self.inner();
            inner.heard.extend(piece);
            if !inner.person.is_empty() {
                inner.person_ended = Instant::now();
            }
            let mixed: Vec<f32> = (0..PIECE)
                .map(|_| {
                    inner.seed = inner
                        .seed
                        .wrapping_mul(1_664_525)
                        .wrapping_add(1_013_904_223);
                    let noise = (inner.seed >> 16) as f32 / 32_768.0 - 1.0;
                    let person = inner.person.pop_front().unwrap_or(0.0);
                    let echo = air.pop_front().unwrap_or(0.0);
                    (person + echo + noise * shape.noise).clamp(-1.0, 1.0)
                })
                .collect();
            if let Some(hearing) = &inner.hearing {
                let mut sound = Vec::new();
                to_microphone.push(&mixed, &mut sound);
                hearing.hears(sound);
            }
            drop(inner);
            next += Duration::from_millis(10);
            std::thread::sleep(next.saturating_duration_since(Instant::now()));
        }
    }
}

impl Devices for Room {
    fn microphones(&mut self) -> Vec<Microphone> {
        match self.inner().microphone {
            Some(Trouble::Unplugged | Trouble::Missing) => Vec::new(),
            _ => vec![Microphone {
                id: "room".to_owned(),
                name: "Made-up microphone".to_owned(),
            }],
        }
    }

    fn default_microphone(&mut self) -> Option<String> {
        Some(self.microphones().first()?.id.clone())
    }

    fn open_microphone(&mut self, _id: &str, into: Hearing) -> Result<Opened, Trouble> {
        let mut inner = self.inner();
        if let Some(trouble) = inner.microphone {
            return Err(trouble);
        }
        into.starts(inner.shape.rate);
        inner.hearing = Some(into);
        inner.changed = true;
        drop(inner);
        self.start().map_err(|_| Trouble::Other)?;
        let room = self.clone();
        Ok(Box::new(Closes(Box::new(move || {
            room.inner().hearing = None;
        }))))
    }

    fn open_loudspeaker(
        &mut self,
        mouth: Arc<Mouth>,
        _lost: Box<dyn Fn() + Send>,
    ) -> Result<Opened, String> {
        self.inner().mouth = Some(mouth);
        self.start()?;
        let room = self.clone();
        Ok(Box::new(Closes(Box::new(move || {
            room.inner().mouth = None;
        }))))
    }
}
