use std::sync::Arc;
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::mpsc::{Receiver, Sender};

use forge_voice::talk::{Ear, Speech, Tell};

use crate::brain::Sense;
use crate::devices::Trouble;
use crate::echo::{EchoRemover, PIECE};
use crate::mouth::Mouth;
use crate::resample::Resampler;
use crate::sound::RATE;
use crate::talk::News;
use crate::turns::speech::WINDOW;
use crate::turns::{Step, Turns};

const BEFORE: usize = RATE * 64 / 100;
const JUDGED: usize = 8 * RATE;
const LOUD: f32 = 0.12;
const FALL: f32 = 0.25;
const TOO_SILENT: usize = 3 * RATE;

pub enum ToEar {
    Open { session: u64, rate: u32 },
    Sound { session: u64, sound: Vec<f32> },
    Close,
    Judged { ask: u64, finished: bool },
}

pub enum ToWords {
    Begin(Vec<f32>),
    More(Vec<f32>),
    Judge { ask: u64, sound: Vec<f32> },
    Finish,
    Drop,
}

pub struct Listening {
    sense: Box<dyn Sense>,
    mouth: Arc<Mouth>,
    words: Sender<ToWords>,
    news: Sender<News>,
    level: Arc<AtomicU32>,
    session: Option<u64>,
    rate: Resampler,
    echo: EchoRemover,
    raw: Vec<f32>,
    clean: Vec<f32>,
    past: Vec<f32>,
    turns: Turns,
    ask: u64,
    zeros: usize,
}

impl Listening {
    pub fn new(
        sense: Box<dyn Sense>,
        mouth: Arc<Mouth>,
        words: Sender<ToWords>,
        news: Sender<News>,
        level: Arc<AtomicU32>,
    ) -> Self {
        Self {
            sense,
            mouth,
            words,
            news,
            level,
            session: None,
            rate: Resampler::new(RATE as u32, RATE as u32),
            echo: EchoRemover::new(),
            raw: Vec::new(),
            clean: Vec::new(),
            past: Vec::new(),
            turns: Turns::default(),
            ask: 0,
            zeros: 0,
        }
    }

    pub fn run(mut self, sounds: &Receiver<ToEar>) {
        while let Ok(next) = sounds.recv() {
            match next {
                ToEar::Open { session, rate } => {
                    self.leave();
                    self.session = Some(session);
                    self.rate = Resampler::new(rate, RATE as u32);
                    self.echo = EchoRemover::new();
                    self.mouth.forget_played();
                    self.sense.rest();
                    self.raw.clear();
                    self.clean.clear();
                    self.past.clear();
                    self.zeros = 0;
                }
                ToEar::Sound { session, sound } if self.session == Some(session) => {
                    self.hear(&sound);
                }
                ToEar::Judged { ask, finished } if ask == self.ask && finished => {
                    if self.turns.finished() == Step::Over {
                        self.over();
                    }
                }
                ToEar::Close => {
                    self.leave();
                    self.session = None;
                }
                ToEar::Sound { .. } | ToEar::Judged { .. } => {}
            }
        }
    }

    fn leave(&mut self) {
        if self.turns.is_open() {
            let _ = self.words.send(ToWords::Drop);
        }
        self.turns = Turns::default();
        self.set_level(0.0);
    }

    fn hear(&mut self, sound: &[f32]) {
        self.rate.push(sound, &mut self.raw);
        let (pieces, rest) = self.raw.as_chunks_mut::<PIECE>();
        for piece in pieces {
            if cfg!(target_os = "macos") {
                let silent = piece.iter().all(|v| *v == 0.0);
                let before = self.zeros;
                self.zeros = if silent { before + PIECE } else { 0 };
                let state = if before < TOO_SILENT && self.zeros >= TOO_SILENT {
                    Some(Ear::Trouble(Trouble::Refused.plain()))
                } else if before >= TOO_SILENT && !silent {
                    Some(Ear::Open)
                } else {
                    None
                };
                if let Some(state) = state {
                    let _ = self.news.send(News::Tell(Tell::Ear { state }));
                }
            }
            self.echo.clean(piece, &self.mouth);
            self.clean.extend_from_slice(piece);
        }
        self.raw = rest.to_vec();
        while let Some(window) = self.clean.first_chunk::<WINDOW>().copied() {
            self.clean.drain(..WINDOW);
            self.window(&window);
        }
    }

    fn window(&mut self, window: &[f32; WINDOW]) {
        let power = window.iter().map(|v| v * v).sum::<f32>() / WINDOW as f32;
        let before = f32::from_bits(self.level.load(Ordering::Relaxed));
        self.set_level((power.sqrt() / LOUD).min(1.0).max(before - FALL));

        let chance = self.sense.speech(window);
        let was_open = self.turns.is_open();
        self.past.extend_from_slice(window);
        let keep = if was_open { JUDGED } else { BEFORE };
        self.past.drain(..self.past.len().saturating_sub(keep));

        let step = self.turns.hear(chance, self.mouth.sounds());
        if was_open {
            let _ = self.words.send(ToWords::More(window.to_vec()));
        }
        match step {
            Step::Began => {
                self.mouth.give_way();
                self.tell(Speech::Began);
                let mut sound = vec![0.0; BEFORE.saturating_sub(self.past.len())];
                sound.extend(&self.past);
                let _ = self.words.send(ToWords::Begin(sound));
            }
            Step::Ask => {
                self.ask += 1;
                let _ = self.words.send(ToWords::Judge {
                    ask: self.ask,
                    sound: self.past.clone(),
                });
            }
            Step::Over => self.over(),
            Step::Waits | Step::GoesOn => {}
        }
    }

    fn over(&mut self) {
        self.past.clear();
        let _ = self.words.send(ToWords::Finish);
    }

    fn set_level(&self, level: f32) {
        self.level.store(level.to_bits(), Ordering::Relaxed);
    }

    fn tell(&self, speech: Speech) {
        let _ = self.news.send(News::Tell(Tell::Hears { speech }));
    }
}
