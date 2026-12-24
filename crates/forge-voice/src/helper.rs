use std::fs::File;
use std::io::{BufRead, BufReader, Write};
use std::path::{Path, PathBuf};
use std::sync::mpsc::{Receiver, RecvTimeoutError, Sender, channel};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::thread;
use std::time::{Duration, Instant};

use forge_paths::os::{ContainedChild, ProcessSpec, StdioMode, spawn_in_process_tree};

use crate::speaker::{Speaker, VoiceChoice, VoiceInfo, VoiceState, Wake};
use crate::talk::{Ask, Ear, Microphone, Speech, TALK_VERSION, Talk, Tell};

const HUMAN: &str = "human:";
const FIRST: &str = "charles";
const PEOPLE: [(&str, &str, &str); 12] = [
    (FIRST, "Charles", "en-GB"),
    ("paul", "Paul", "en-GB"),
    ("peter_yearsley", "Peter", "en-GB"),
    ("stuart_bell", "Stuart", "en-GB"),
    ("anna", "Anna", "en-GB"),
    ("vera", "Vera", "en-GB"),
    ("fantine", "Fantine", "en-GB"),
    ("eponine", "Eponine", "en-GB"),
    ("george", "George", "en-US"),
    ("michael", "Michael", "en-US"),
    ("jane", "Jane", "en-US"),
    ("mary", "Mary", "en-US"),
];

const TO_START: Duration = Duration::from_secs(60);
const GOODBYE: Duration = Duration::from_secs(1);

pub const TOO_OLD: &str = "This processor is too old for talking. Typing works as before.";
const NO_PROGRAM: &str =
    "A part of Forge that speaks and listens is missing. Install Forge again to bring it back.";
const TOO_SLOW: &str = "The voice did not start in time. Close programs you don't need, leave this screen and open it again.";
const DIED: &str = "The voice stopped by itself twice. Leave this screen and open it again.";

pub fn voices() -> Vec<VoiceInfo> {
    PEOPLE
        .iter()
        .map(|(id, name, language)| VoiceInfo {
            id: format!("{HUMAN}{id}"),
            name: (*name).to_owned(),
            language: (*language).to_owned(),
        })
        .collect()
}

pub fn known_voice(id: &str) -> &'static str {
    let id = id.strip_prefix(HUMAN).unwrap_or(id);
    PEOPLE
        .iter()
        .find(|person| person.0 == id)
        .map_or(FIRST, |person| person.0)
}

struct Board {
    state: VoiceState,
    level: f32,
    ear: Ear,
    ear_level: f32,
    microphones: Vec<Microphone>,
    speech: Vec<Speech>,
    turn: bool,
    first: u64,
    begun: usize,
    no_sound: Option<String>,
}

impl Board {
    fn new() -> Self {
        Self {
            state: VoiceState::Starting,
            level: 0.0,
            ear: Ear::Closed,
            ear_level: 0.0,
            microphones: Vec::new(),
            speech: Vec::new(),
            turn: false,
            first: 0,
            begun: 0,
            no_sound: None,
        }
    }
}

type Shared = Arc<Mutex<Board>>;

fn board(shared: &Shared) -> MutexGuard<'_, Board> {
    shared.lock().unwrap_or_else(PoisonError::into_inner)
}

enum Order {
    Ask(Ask),
    Told { life: u32, tell: Tell },
    Ended { life: u32 },
    Quit,
}

struct Human {
    shared: Shared,
    orders: Sender<Order>,
    next: u64,
}

pub fn human(
    program: PathBuf,
    models: PathBuf,
    microphone: Option<String>,
    audible: bool,
    wake: Arc<dyn Fn() + Send + Sync>,
) -> Box<dyn Talk> {
    let shared = Arc::new(Mutex::new(Board::new()));
    let (orders, taken) = channel();
    let keeper = Keeper {
        program,
        models,
        audible,
        voice: FIRST,
        rate_pct: 100,
        microphone,
        listening: false,
        shared: Arc::clone(&shared),
        orders: orders.clone(),
        wake,
        life: 0,
        ready: false,
    };
    let started = thread::Builder::new()
        .name("speech-helper".to_owned())
        .spawn(move || keeper.run(&taken));
    if started.is_err() {
        board(&shared).state = VoiceState::Unavailable(NO_PROGRAM.to_owned());
    }
    Box::new(Human {
        shared,
        orders,
        next: 0,
    })
}

impl Human {
    fn ask(&self, ask: Ask) {
        let _ = self.orders.send(Order::Ask(ask));
    }
}

impl Speaker for Human {
    fn say(&mut self, sentence: String) {
        let id = self.next;
        self.next += 1;
        self.ask(Ask::Say { id, text: sentence });
    }

    fn stop(&mut self) {
        let mut board = board(&self.shared);
        board.first = self.next;
        board.begun = 0;
        board.level = 0.0;
        if board.state == VoiceState::Speaking {
            board.state = VoiceState::Ready;
        }
        drop(board);
        self.ask(Ask::Hush);
    }

    fn choose(&mut self, choice: VoiceChoice) {
        self.ask(Ask::Voice {
            id: known_voice(choice.id.as_deref().unwrap_or(FIRST)).to_owned(),
            rate_pct: choice.rate_pct,
        });
    }

    fn voices(&self) -> Vec<VoiceInfo> {
        voices()
    }

    fn state(&self) -> VoiceState {
        board(&self.shared).state.clone()
    }

    fn level(&self) -> f32 {
        board(&self.shared).level
    }
}

impl Talk for Human {
    fn listen(&mut self, on: bool) {
        let mut board = board(&self.shared);
        let works = !matches!(board.state, VoiceState::Unavailable(_));
        if on && works && board.ear == Ear::Closed {
            board.ear = Ear::Opening;
        }
        drop(board);
        self.ask(Ask::Listen { on });
    }

    fn use_microphone(&mut self, id: Option<String>) {
        self.ask(Ask::Microphone { id });
    }

    fn microphones(&self) -> Vec<Microphone> {
        board(&self.shared).microphones.clone()
    }

    fn ear(&self) -> Ear {
        board(&self.shared).ear.clone()
    }

    fn ear_level(&self) -> f32 {
        board(&self.shared).ear_level
    }

    fn take_speech(&mut self) -> Vec<Speech> {
        std::mem::take(&mut board(&self.shared).speech)
    }

    fn begun(&self) -> usize {
        board(&self.shared).begun
    }

    fn sound_trouble(&self) -> Option<String> {
        board(&self.shared).no_sound.clone()
    }
}

impl Drop for Human {
    fn drop(&mut self) {
        let _ = self.orders.send(Order::Quit);
    }
}

struct Keeper {
    program: PathBuf,
    models: PathBuf,
    audible: bool,
    voice: &'static str,
    rate_pct: u16,
    microphone: Option<String>,
    listening: bool,
    shared: Shared,
    orders: Sender<Order>,
    wake: Wake,
    life: u32,
    ready: bool,
}

struct Running {
    child: ContainedChild,
    stdin: Option<File>,
    since: Instant,
}

impl Running {
    fn tell(&mut self, ask: &Ask) {
        let sent = serde_json::to_string(ask).is_ok_and(|line| {
            self.stdin
                .as_mut()
                .is_some_and(|stdin| writeln!(stdin, "{line}").is_ok())
        });
        if !sent {
            self.stdin = None;
        }
    }

    fn end(mut self) {
        self.tell(&Ask::Bye);
        self.stdin = None;
        let last = Instant::now() + GOODBYE;
        while Instant::now() < last {
            if !matches!(self.child.try_wait(), Ok(None)) {
                return;
            }
            thread::sleep(Duration::from_millis(20));
        }
        let _ = self.child.terminate_tree(Duration::ZERO);
    }
}

impl Keeper {
    fn run(mut self, orders: &Receiver<Order>) {
        let mut running = match self.start() {
            Ok(running) => Some(running),
            Err(why) => {
                self.give_up(why);
                None
            }
        };
        loop {
            let order = match &running {
                Some(child) if !self.ready => {
                    let left = TO_START.saturating_sub(child.since.elapsed());
                    orders.recv_timeout(left)
                }
                _ => orders.recv().map_err(|_| RecvTimeoutError::Disconnected),
            };
            match order {
                Ok(Order::Ask(ask)) => {
                    self.remember(&ask);
                    if let Some(running) = &mut running {
                        running.tell(&ask);
                    }
                }
                Ok(Order::Told { life, tell }) if life == self.life => {
                    let failed = matches!(tell, Tell::Failed { .. });
                    self.told(tell);
                    if failed && let Some(running) = running.take() {
                        running.end();
                    }
                }
                Ok(Order::Ended { life }) if life == self.life && running.is_some() => {
                    drop(running.take());
                    tracing::warn!(life, "the speech helper ended by itself");
                    self.forget_turn();
                    if self.life > 1 {
                        self.give_up(DIED);
                        continue;
                    }
                    match self.start() {
                        Ok(again) => running = Some(again),
                        Err(why) => self.give_up(why),
                    }
                }
                Ok(Order::Told { .. } | Order::Ended { .. }) => {}
                Err(RecvTimeoutError::Timeout) => {
                    drop(running.take());
                    self.give_up(TOO_SLOW);
                }
                Ok(Order::Quit) | Err(RecvTimeoutError::Disconnected) => {
                    if let Some(running) = running {
                        running.end();
                    }
                    return;
                }
            }
        }
    }

    fn start(&mut self) -> Result<Running, &'static str> {
        if !processor_is_enough() {
            return Err(TOO_OLD);
        }
        self.life += 1;
        self.ready = false;
        let folder = self.program.parent().unwrap_or(Path::new("."));
        let spec = ProcessSpec {
            program: self.program.clone().into_os_string(),
            args: Vec::new(),
            env_removals: Vec::new(),
            env_overrides: Vec::new(),
            cwd: folder.to_path_buf(),
            stdin: StdioMode::Pipe,
            stdout: StdioMode::Pipe,
            stderr: StdioMode::Null,
        };
        let failed = |error: std::io::Error| {
            tracing::warn!(%error, "the speech helper did not start");
            NO_PROGRAM
        };
        let mut child = spawn_in_process_tree(&spec).map_err(failed)?;
        let stdout = child.take_stdout().ok_or(NO_PROGRAM)?;
        let (orders, life) = (self.orders.clone(), self.life);
        thread::Builder::new()
            .name("speech-tells".to_owned())
            .spawn(move || {
                for line in BufReader::new(stdout).lines() {
                    let Ok(line) = line else { break };
                    if let Ok(tell) = serde_json::from_str(&line)
                        && orders.send(Order::Told { life, tell }).is_err()
                    {
                        return;
                    }
                }
                let _ = orders.send(Order::Ended { life });
            })
            .map_err(failed)?;
        let mut running = Running {
            stdin: child.take_stdin(),
            child,
            since: Instant::now(),
        };
        running.tell(&Ask::Start {
            version: TALK_VERSION,
            models: self.models.clone(),
            voice: self.voice.to_owned(),
            microphone: self.microphone.clone(),
            audible: self.audible,
        });
        if self.rate_pct != 100 {
            running.tell(&Ask::Voice {
                id: self.voice.to_owned(),
                rate_pct: self.rate_pct,
            });
        }
        if self.listening {
            running.tell(&Ask::Listen { on: true });
        }
        self.change(|board| {
            board.state = VoiceState::Starting;
            board.no_sound = None;
        });
        Ok(running)
    }

    fn remember(&mut self, ask: &Ask) {
        match ask {
            Ask::Listen { on } => self.listening = *on,
            Ask::Microphone { id } => self.microphone.clone_from(id),
            Ask::Voice { id, rate_pct } => {
                self.voice = known_voice(id);
                self.rate_pct = *rate_pct;
            }
            _ => {}
        }
    }

    fn told(&mut self, tell: Tell) {
        self.ready |= matches!(tell, Tell::Ready { .. });
        if let Tell::Failed { why } = tell {
            self.forget_turn();
            self.give_up(&why);
            return;
        }
        self.change(|board| match tell {
            Tell::Ready { .. } => board.state = VoiceState::Ready,
            Tell::Microphones { all } => board.microphones = all,
            Tell::Ear { state } => {
                if state != Ear::Open {
                    board.ear_level = 0.0;
                }
                board.ear = state;
            }
            Tell::Levels { voice, microphone } => {
                board.level = voice;
                board.ear_level = microphone;
            }
            Tell::Hears { speech } => {
                match &speech {
                    Speech::Began => board.turn = true,
                    Speech::Said(_) | Speech::Nothing => {
                        board.turn = false;
                        if board.state == VoiceState::Speaking {
                            board.state = VoiceState::Ready;
                        }
                    }
                    Speech::SoFar(_) => {}
                }
                board.speech.push(speech);
            }
            Tell::Speaking { id } if id >= board.first => {
                board.begun = (id - board.first) as usize + 1;
                board.state = VoiceState::Speaking;
            }
            Tell::Quiet if board.state == VoiceState::Speaking => {
                board.state = VoiceState::Ready;
            }
            Tell::Sound { trouble } => board.no_sound = trouble,
            Tell::Speaking { .. } | Tell::Quiet | Tell::Failed { .. } => {}
        });
    }

    fn forget_turn(&self) {
        self.change(|board| {
            if std::mem::take(&mut board.turn) {
                board.speech.push(Speech::Nothing);
            }
            board.level = 0.0;
            board.ear_level = 0.0;
            if board.ear != Ear::Closed {
                board.ear = Ear::Opening;
            }
        });
    }

    fn give_up(&self, why: &str) {
        self.change(|board| {
            board.state = VoiceState::Unavailable(why.to_owned());
            board.ear = Ear::Closed;
        });
    }

    fn change(&self, change: impl FnOnce(&mut Board)) {
        change(&mut board(&self.shared));
        (self.wake)();
    }
}

#[cfg(target_arch = "x86_64")]
pub fn processor_is_enough() -> bool {
    cfg!(not(windows))
        || (is_x86_feature_detected!("avx2")
            && is_x86_feature_detected!("fma")
            && is_x86_feature_detected!("bmi1")
            && is_x86_feature_detected!("bmi2")
            && is_x86_feature_detected!("f16c")
            && is_x86_feature_detected!("lzcnt")
            && is_x86_feature_detected!("movbe"))
}

#[cfg(not(target_arch = "x86_64"))]
pub fn processor_is_enough() -> bool {
    true
}
