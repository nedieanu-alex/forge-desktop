use std::collections::VecDeque;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::Sender;
use std::sync::{Arc, Condvar, Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant};

use forge_voice::talk::Tell;

use crate::talk::News;
use crate::voice::{FRAME, VOICE_RATE};

const MOST_WAITING: usize = 8 * VOICE_RATE;
const TO_BEGIN: usize = 2 * FRAME;
const FADE: usize = VOICE_RATE / 200;
const RINGS_ON: usize = VOICE_RATE / 4;
const PIECE: usize = VOICE_RATE / 100;
const MOST_PLAYED: usize = VOICE_RATE / 2;
const LOUD: f32 = 0.25;
const FALL_A_SECOND: f32 = 7.5;

#[derive(Default)]
struct Inner {
    hushes: u64,
    waiting: VecDeque<f32>,
    starts: VecDeque<(usize, u64)>,
    unfinished: usize,
    flowing: bool,
    speaking: bool,
    held: bool,
    fading: VecDeque<f32>,
    since_sound: usize,
    level: f32,
    played: VecDeque<f32>,
    least_played: usize,
    looked: usize,
}

pub struct Mouth {
    inner: Mutex<Inner>,
    room: Condvar,
    news: Sender<News>,
}

impl Mouth {
    pub fn new(news: Sender<News>) -> Arc<Self> {
        let inner = Inner {
            since_sound: RINGS_ON,
            ..Inner::default()
        };
        Arc::new(Self {
            inner: Mutex::new(inner),
            room: Condvar::new(),
            news,
        })
    }

    fn inner(&self) -> MutexGuard<'_, Inner> {
        self.inner.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn tell(&self, tell: Tell) {
        let _ = self.news.send(News::Tell(tell));
    }

    pub fn expect(&self) -> u64 {
        let mut inner = self.inner();
        inner.unfinished += 1;
        inner.speaking = true;
        inner.hushes
    }

    pub fn begin(&self, hushes: u64, id: u64) -> bool {
        let mut inner = self.inner();
        if inner.hushes != hushes {
            return false;
        }
        let at = inner.waiting.len();
        inner.starts.push_back((at, id));
        true
    }

    pub fn give(&self, hushes: u64, sound: &[f32]) -> bool {
        let mut inner = self.inner();
        while inner.hushes == hushes && inner.waiting.len() > MOST_WAITING {
            inner = self
                .room
                .wait(inner)
                .unwrap_or_else(PoisonError::into_inner);
        }
        if inner.hushes != hushes {
            return false;
        }
        inner.waiting.extend(sound);
        true
    }

    pub fn end(&self, hushes: u64) {
        let mut inner = self.inner();
        if inner.hushes == hushes {
            inner.unfinished -= 1;
        }
    }

    pub fn hush(&self) {
        self.stop(false);
    }

    pub fn give_way(&self) {
        self.stop(true);
    }

    pub fn go_on(&self) {
        self.inner().held = false;
    }

    fn stop(&self, hold: bool) {
        let mut inner = self.inner();
        inner.hushes += 1;
        inner.held |= hold;
        if inner.flowing {
            let rest = inner.waiting.len().min(FADE);
            let fading: Vec<f32> = inner
                .waiting
                .drain(..rest)
                .enumerate()
                .map(|(i, v)| v * (1.0 - i as f32 / FADE as f32))
                .collect();
            inner.fading.extend(fading);
        }
        inner.waiting.clear();
        inner.starts.clear();
        inner.unfinished = 0;
        inner.flowing = false;
        let spoke = std::mem::take(&mut inner.speaking);
        drop(inner);
        self.room.notify_all();
        if spoke && !hold {
            self.tell(Tell::Quiet);
        }
    }

    pub fn take(&self, out: &mut [f32]) {
        let mut inner = self.inner();
        let ready =
            inner.waiting.len() >= TO_BEGIN || inner.unfinished == 0 || inner.starts.len() > 1;
        inner.flowing = !inner.held
            && !inner.waiting.is_empty()
            && inner.fading.is_empty()
            && (inner.flowing || ready);
        let from_fade = !inner.fading.is_empty();
        let mut begun = Vec::new();
        let mut taken = 0;
        for v in out.iter_mut() {
            let next = if from_fade {
                inner.fading.pop_front()
            } else if inner.flowing {
                inner.waiting.pop_front()
            } else {
                None
            };
            taken += usize::from(next.is_some());
            *v = next.unwrap_or(0.0);
        }
        if !inner.held && !from_fade {
            while let Some((at, id)) = inner.starts.front().copied() {
                let empty = inner.waiting.is_empty() && inner.unfinished == 0;
                if !(at < taken || (at == taken && empty)) {
                    break;
                }
                inner.starts.pop_front();
                begun.push(id);
            }
            for start in &mut inner.starts {
                start.0 -= taken;
            }
        }
        inner.since_sound = if taken > 0 {
            0
        } else {
            inner.since_sound.saturating_add(out.len())
        };
        let power = out.iter().map(|v| v * v).sum::<f32>() / out.len().max(1) as f32;
        let fall = FALL_A_SECOND * out.len() as f32 / VOICE_RATE as f32;
        inner.level = (power.sqrt() / LOUD).min(1.0).max(inner.level - fall);

        inner.played.extend(&*out);
        let over = inner.played.len().saturating_sub(MOST_PLAYED);
        inner.played.drain(..over);

        let done = inner.speaking && inner.waiting.is_empty() && inner.unfinished == 0;
        if done {
            inner.speaking = false;
        }
        drop(inner);
        self.room.notify_all();
        for id in begun {
            self.tell(Tell::Speaking { id });
        }
        if done {
            self.tell(Tell::Quiet);
        }
    }

    pub fn just_played(&self, out: &mut [f32; PIECE]) {
        const LOOK_EVERY: usize = 200;
        let mut inner = self.inner();
        inner.least_played = inner.least_played.min(inner.played.len());
        inner.looked += 1;
        if inner.looked >= LOOK_EVERY {
            if inner.least_played > 2 * PIECE {
                inner.played.drain(..PIECE);
            }
            inner.looked = 0;
            inner.least_played = usize::MAX;
        }
        for v in out {
            *v = inner.played.pop_front().unwrap_or(0.0);
        }
    }

    pub fn forget_played(&self) {
        let mut inner = self.inner();
        inner.played.clear();
        inner.looked = 0;
        inner.least_played = usize::MAX;
    }

    pub fn sounds(&self) -> bool {
        self.inner().since_sound < RINGS_ON
    }

    pub fn level(&self) -> f32 {
        self.inner().level
    }
}

pub struct SilentClock(Arc<AtomicBool>);

impl SilentClock {
    pub fn start(mouth: Arc<Mouth>) -> Self {
        let running = Arc::new(AtomicBool::new(true));
        let goes_on = Arc::clone(&running);
        let _ = std::thread::Builder::new()
            .name("silent-clock".to_owned())
            .spawn(move || {
                let mut next = Instant::now();
                let mut unheard = [0.0; PIECE];
                while goes_on.load(Ordering::Relaxed) {
                    mouth.take(&mut unheard);
                    next += Duration::from_millis(10);
                    std::thread::sleep(next.saturating_duration_since(Instant::now()));
                }
            });
        Self(running)
    }
}

impl Drop for SilentClock {
    fn drop(&mut self) {
        self.0.store(false, Ordering::Relaxed);
    }
}
