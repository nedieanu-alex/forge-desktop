use std::collections::VecDeque;
use std::sync::mpsc::{Receiver, RecvTimeoutError, Sender, channel};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant};

use crate::loudness::Loudness;
use crate::speaker::{
    MAX_RATE_PCT, MIN_RATE_PCT, QUEUE_LIMIT, Speaker, VoiceChoice, VoiceInfo, VoiceState, Wake,
};
use crate::voices::{SystemVoice, pick};

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[cfg_attr(not(windows), allow(dead_code))]
pub(crate) enum VoiceFault {
    #[cfg_attr(
        not(any(target_os = "macos", target_os = "linux")),
        error("No voice is installed. Add one in Windows Settings, Time & language, Speech.")
    )]
    #[cfg_attr(
        target_os = "macos",
        error("No voice is installed. Add one in System Settings, Accessibility, Spoken Content.")
    )]
    #[cfg_attr(
        target_os = "linux",
        error("No voice is installed. Install the espeak-ng package, then try again.")
    )]
    NoVoice,
    #[error(
        "Windows has no media parts here. Add the Media Feature Pack in Windows Settings, Optional features."
    )]
    NoMediaParts,
    #[error("No sound output was found. Connect speakers or headphones, then try again.")]
    NoOutput,
    #[error("The sound output stopped answering. Check the speakers, then try again.")]
    Stalled,
    #[error("The voice took too long. Try again, or choose another voice.")]
    TooSlow,
    #[error("The voice did not start. Leave this screen and open it again.")]
    NeverStarted,
    #[error("The voice stopped working. Leave this screen and open it again.")]
    Gone,
    #[error("The voice failed: {0}")]
    Engine(String),
    #[cfg(not(any(windows, target_os = "macos", target_os = "linux")))]
    #[error("no built-in voice on this system")]
    OtherSystem,
}

pub(crate) struct Clip<S> {
    pub sound: S,
    pub loudness: Loudness,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Progress {
    #[cfg_attr(not(windows), allow(dead_code))]
    Opening,
    At(Duration),
    Ended,
    Failed(VoiceFault),
}

pub(crate) trait Engine {
    type Sound;
    fn voices(&self) -> Vec<VoiceInfo>;
    fn system_voice(&self) -> SystemVoice;
    fn choose(&mut self, voice: Option<&VoiceInfo>, rate_pct: u16) -> Result<(), VoiceFault>;
    fn prepare(&mut self, text: &str) -> Result<(), VoiceFault>;
    fn prepared(&mut self) -> Option<Result<Clip<Self::Sound>, VoiceFault>>;
    fn cancel(&mut self);
    fn play(&mut self, sound: Self::Sound) -> Result<(), VoiceFault>;
    fn progress(&mut self) -> Progress;
    fn silence(&mut self);
}

#[cfg(not(any(windows, target_os = "macos", target_os = "linux")))]
pub(crate) enum NoEngine {}

#[cfg(not(any(windows, target_os = "macos", target_os = "linux")))]
impl Engine for NoEngine {
    type Sound = ();
    fn voices(&self) -> Vec<VoiceInfo> {
        match *self {}
    }
    fn system_voice(&self) -> SystemVoice {
        match *self {}
    }
    fn choose(&mut self, _: Option<&VoiceInfo>, _: u16) -> Result<(), VoiceFault> {
        match *self {}
    }
    fn prepare(&mut self, _: &str) -> Result<(), VoiceFault> {
        match *self {}
    }
    fn prepared(&mut self) -> Option<Result<Clip<()>, VoiceFault>> {
        match *self {}
    }
    fn cancel(&mut self) {
        match *self {}
    }
    fn play(&mut self, (): ()) -> Result<(), VoiceFault> {
        match *self {}
    }
    fn progress(&mut self) -> Progress {
        match *self {}
    }
    fn silence(&mut self) {
        match *self {}
    }
}

#[derive(Debug, Clone, Copy)]
pub(crate) struct Limits {
    pub tick: Duration,
    pub start: Duration,
    pub prepare: Duration,
    pub stall: Duration,
    pub retry: Duration,
}

impl Default for Limits {
    fn default() -> Self {
        Self {
            tick: Duration::from_millis(10),
            start: Duration::from_secs(20),
            prepare: Duration::from_secs(10),
            stall: Duration::from_secs(3),
            retry: Duration::from_secs(2),
        }
    }
}

const CLOCK_JUMP: Duration = Duration::from_millis(80);
const CLOCK_TRUST: Duration = Duration::from_millis(300);
const GOODBYE: Duration = Duration::from_millis(300);
const FAILURES_IN_A_ROW: u32 = 2;

struct Heard {
    loudness: Loudness,
    zero: Instant,
    trusted_until: Instant,
}

impl Heard {
    fn level(&self, now: Instant) -> f32 {
        if now > self.trusted_until {
            return 0.0;
        }
        self.loudness.at(now.saturating_duration_since(self.zero))
    }

    fn sync(&mut self, now: Instant, position: Duration) {
        let Some(zero) = now.checked_sub(position) else {
            return;
        };
        let late = zero.saturating_duration_since(self.zero);
        let early = self.zero.saturating_duration_since(zero);
        if late.max(early) > CLOCK_JUMP {
            self.zero = zero;
        } else {
            self.zero = self.zero + late / 8 - early / 8;
        }
        self.trusted_until = now + CLOCK_TRUST;
    }
}

struct Board {
    state: VoiceState,
    since: Instant,
    voices: Vec<VoiceInfo>,
    queue: VecDeque<String>,
    epoch: u64,
    heard: Option<Heard>,
}

struct Shared {
    board: Mutex<Board>,
    wake: Wake,
}

impl Shared {
    fn board(&self) -> MutexGuard<'_, Board> {
        self.board.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn change(&self, state: VoiceState) {
        {
            let mut board = self.board();
            if board.state == state {
                return;
            }
            board.state = state;
            board.since = Instant::now();
        }
        (self.wake)();
    }
}

enum Order {
    Look,
    Choose(VoiceChoice),
    Quit,
}

pub(crate) struct Remote {
    shared: Arc<Shared>,
    orders: Sender<Order>,
    gone: Receiver<()>,
    limits: Limits,
}

impl Remote {
    pub fn start<E, F>(open: F, wake: Wake, limits: Limits) -> Self
    where
        E: Engine + 'static,
        F: FnMut() -> Result<E, VoiceFault> + Send + 'static,
    {
        let shared = Arc::new(Shared {
            board: Mutex::new(Board {
                state: VoiceState::Starting,
                since: Instant::now(),
                voices: Vec::new(),
                queue: VecDeque::new(),
                epoch: 0,
                heard: None,
            }),
            wake,
        });
        let (orders, inbox) = channel();
        let (left, gone) = channel();
        let theirs = Arc::clone(&shared);
        let spawned = std::thread::Builder::new()
            .name("forge-voice".to_owned())
            .spawn(move || {
                let exit = Exit {
                    shared: Arc::clone(&theirs),
                    _left: left,
                };
                Worker::new(open, theirs, limits).run(&inbox);
                drop(exit);
            });
        if let Err(err) = spawned {
            shared.change(VoiceState::Unavailable(
                VoiceFault::Engine(err.to_string()).to_string(),
            ));
        }
        Self {
            shared,
            orders,
            gone,
            limits,
        }
    }

    fn order(&self, order: Order) {
        let _ = self.orders.send(order);
    }
}

struct Exit {
    shared: Arc<Shared>,
    _left: Sender<()>,
}

impl Drop for Exit {
    fn drop(&mut self) {
        {
            let mut board = self.shared.board();
            board.heard = None;
            board.queue.clear();
        }
        self.shared
            .change(VoiceState::Unavailable(VoiceFault::Gone.to_string()));
    }
}

impl Speaker for Remote {
    fn say(&mut self, sentence: String) {
        let sentence = sentence.replace(char::is_control, " ");
        if sentence.trim().is_empty() {
            return;
        }
        {
            let mut board = self.shared.board();
            if board.queue.len() >= QUEUE_LIMIT {
                return;
            }
            board.queue.push_back(sentence);
        }
        self.order(Order::Look);
    }

    fn stop(&mut self) {
        let was_speaking = {
            let mut board = self.shared.board();
            board.epoch += 1;
            board.queue.clear();
            board.heard = None;
            board.state == VoiceState::Speaking
        };
        self.order(Order::Look);
        if was_speaking {
            self.shared.change(VoiceState::Ready);
        }
    }

    fn choose(&mut self, choice: VoiceChoice) {
        self.order(Order::Choose(choice));
    }

    fn voices(&self) -> Vec<VoiceInfo> {
        self.shared.board().voices.clone()
    }

    fn state(&self) -> VoiceState {
        let board = self.shared.board();
        if board.state == VoiceState::Starting && board.since.elapsed() > self.limits.start {
            return VoiceState::Unavailable(VoiceFault::NeverStarted.to_string());
        }
        board.state.clone()
    }

    fn level(&self) -> f32 {
        let board = self.shared.board();
        board
            .heard
            .as_ref()
            .map_or(0.0, |heard| heard.level(Instant::now()))
    }
}

impl Drop for Remote {
    fn drop(&mut self) {
        self.stop();
        self.order(Order::Quit);
        let _ = self.gone.recv_timeout(GOODBYE);
    }
}

struct Preparing {
    text: String,
    epoch: u64,
    since: Instant,
}

struct Waiting<S> {
    text: String,
    epoch: u64,
    clip: Clip<S>,
}

struct Track {
    epoch: u64,
    loudness: Option<Loudness>,
    position: Duration,
    moved: Instant,
}

struct Worker<E: Engine, F> {
    open: F,
    shared: Arc<Shared>,
    limits: Limits,
    choice: VoiceChoice,
    tried: Option<Instant>,
    preparing: Option<Preparing>,
    waiting: Option<Waiting<E::Sound>>,
    track: Option<Track>,
    failures: u32,
    engine: Option<E>,
}

impl<E, F> Worker<E, F>
where
    E: Engine,
    F: FnMut() -> Result<E, VoiceFault>,
{
    fn new(open: F, shared: Arc<Shared>, limits: Limits) -> Self {
        Self {
            open,
            shared,
            limits,
            choice: VoiceChoice::default(),
            tried: None,
            preparing: None,
            waiting: None,
            track: None,
            failures: 0,
            engine: None,
        }
    }

    fn run(mut self, inbox: &Receiver<Order>) {
        self.reopen();
        loop {
            let busy = self.preparing.is_some() || self.waiting.is_some() || self.track.is_some();
            let order = if busy {
                match inbox.recv_timeout(self.limits.tick) {
                    Ok(order) => order,
                    Err(RecvTimeoutError::Timeout) => Order::Look,
                    Err(RecvTimeoutError::Disconnected) => return,
                }
            } else {
                match inbox.recv() {
                    Ok(order) => order,
                    Err(_) => return,
                }
            };
            match order {
                Order::Look => {}
                Order::Choose(choice) => self.choose(choice),
                Order::Quit => return,
            }
            if let Err(fault) = self.step() {
                self.fail(&fault);
            }
        }
    }

    fn reopen(&mut self) {
        self.engine = None;
        self.tried = Some(Instant::now());
        let opened = (self.open)().and_then(|mut engine| {
            let voices = engine.voices();
            if voices.is_empty() {
                return Err(VoiceFault::NoVoice);
            }
            apply(&mut engine, &voices, &self.choice)?;
            Ok((engine, voices))
        });
        match opened {
            Ok((engine, voices)) => {
                self.engine = Some(engine);
                self.failures = 0;
                self.shared.board().voices = voices;
                self.shared.change(VoiceState::Ready);
            }
            Err(fault) => self.fail(&fault),
        }
    }

    fn fail(&mut self, fault: &VoiceFault) {
        tracing::warn!(%fault, "voice unavailable");
        self.preparing = None;
        self.waiting = None;
        self.track = None;
        if let Some(mut engine) = self.engine.take() {
            engine.cancel();
            engine.silence();
        }
        {
            let mut board = self.shared.board();
            board.queue.clear();
            board.heard = None;
        }
        self.shared
            .change(VoiceState::Unavailable(fault.to_string()));
    }

    fn choose(&mut self, choice: VoiceChoice) {
        self.choice = VoiceChoice {
            rate_pct: choice.rate_pct.clamp(MIN_RATE_PCT, MAX_RATE_PCT),
            ..choice
        };
        let Some(engine) = self.engine.as_mut() else {
            return;
        };
        let again = [
            self.preparing.take().map(|p| (p.epoch, p.text)),
            self.waiting.take().map(|w| (w.epoch, w.text)),
        ];
        engine.cancel();
        let voices = {
            let mut board = self.shared.board();
            for (epoch, text) in again.into_iter().flatten() {
                if epoch == board.epoch {
                    board.queue.push_front(text);
                }
            }
            board.voices.clone()
        };
        if let Err(fault) = apply(engine, &voices, &self.choice) {
            self.fail(&fault);
        }
    }

    fn step(&mut self) -> Result<(), VoiceFault> {
        if self.engine.is_none() {
            if self.shared.board().queue.is_empty() {
                return Ok(());
            }
            if self
                .tried
                .is_some_and(|tried| tried.elapsed() < self.limits.retry)
            {
                self.shared.board().queue.clear();
                return Ok(());
            }
            self.reopen();
        }
        let Some(engine) = self.engine.as_mut() else {
            return Ok(());
        };
        let epoch = self.shared.board().epoch;
        let now = Instant::now();

        if self.track.as_ref().is_some_and(|t| t.epoch != epoch) {
            engine.silence();
            self.track = None;
        }
        if self.preparing.as_ref().is_some_and(|p| p.epoch != epoch) {
            engine.cancel();
            self.preparing = None;
        }
        if self.waiting.as_ref().is_some_and(|w| w.epoch != epoch) {
            self.waiting = None;
        }

        if let Some(track) = self.track.as_mut() {
            match engine.progress() {
                Progress::At(position) if position > track.position => {
                    track.position = position;
                    track.moved = now;
                    self.shared.hear(track, now);
                }
                Progress::Opening | Progress::At(_) => {
                    if now.duration_since(track.moved) > self.limits.stall {
                        return Err(VoiceFault::Stalled);
                    }
                }
                Progress::Ended => {
                    engine.silence();
                    self.track = None;
                    let mut board = self.shared.board();
                    if board.epoch == epoch {
                        board.heard = None;
                    }
                }
                Progress::Failed(fault) => return Err(fault),
            }
        }

        if let Some(preparing) = self.preparing.take() {
            match engine.prepared() {
                Some(Ok(clip)) => {
                    self.failures = 0;
                    self.waiting = Some(Waiting {
                        text: preparing.text,
                        epoch,
                        clip,
                    });
                }
                Some(Err(fault)) => {
                    self.failures += 1;
                    if self.failures >= FAILURES_IN_A_ROW {
                        return Err(fault);
                    }
                    tracing::warn!(%fault, "one sentence was not spoken");
                }
                None if now.duration_since(preparing.since) > self.limits.prepare => {
                    return Err(VoiceFault::TooSlow);
                }
                None => self.preparing = Some(preparing),
            }
        }

        if self.track.is_none()
            && let Some(next) = self.waiting.take()
        {
            engine.play(next.clip.sound)?;
            self.track = Some(Track {
                epoch,
                loudness: Some(next.clip.loudness),
                position: Duration::ZERO,
                moved: Instant::now(),
            });
        }

        if self.preparing.is_none() && self.waiting.is_none() {
            let next = {
                let mut board = self.shared.board();
                let current = board.epoch;
                board.queue.pop_front().map(|text| (current, text))
            };
            if let Some((epoch, text)) = next {
                engine.prepare(&text)?;
                self.preparing = Some(Preparing {
                    text,
                    epoch,
                    since: Instant::now(),
                });
            }
        }

        if self.track.is_none() && self.preparing.is_none() && self.waiting.is_none() {
            self.shared.rest();
        }
        Ok(())
    }
}

impl Shared {
    fn hear(&self, track: &mut Track, now: Instant) {
        {
            let mut board = self.board();
            if board.epoch != track.epoch {
                return;
            }
            if let Some(loudness) = track.loudness.take() {
                board.heard = Some(Heard {
                    loudness,
                    zero: now.checked_sub(track.position).unwrap_or(now),
                    trusted_until: now,
                });
            }
            if let Some(heard) = board.heard.as_mut() {
                heard.sync(now, track.position);
            }
            if board.state == VoiceState::Speaking {
                return;
            }
            board.state = VoiceState::Speaking;
            board.since = now;
        }
        (self.wake)();
    }

    fn rest(&self) {
        {
            let mut board = self.board();
            if board.state != VoiceState::Speaking || !board.queue.is_empty() {
                return;
            }
            board.state = VoiceState::Ready;
            board.since = Instant::now();
        }
        (self.wake)();
    }
}

fn apply<E: Engine>(
    engine: &mut E,
    voices: &[VoiceInfo],
    choice: &VoiceChoice,
) -> Result<(), VoiceFault> {
    let voice = pick(voices, choice.id.as_deref(), &engine.system_voice());
    engine.choose(voice, choice.rate_pct)
}
