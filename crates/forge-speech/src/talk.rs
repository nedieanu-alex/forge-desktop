use std::io::{BufRead, Write};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::mpsc::{Receiver, RecvTimeoutError, Sender, channel};
use std::thread;
use std::time::{Duration, Instant};

use forge_voice::helper::known_voice;
use forge_voice::talk::{Ask, Speech, TALK_VERSION, Tell};

use crate::brain::{Brain, Hears, Speaks};
use crate::devices::{Desk, Devices, Order};
use crate::ear::{Listening, ToEar, ToWords};
use crate::fault::{Fault, Result};
use crate::mouth::Mouth;
use crate::stretch::Stretch;

const LEVELS_EVERY: Duration = Duration::from_millis(66);
const LEVEL_STEP: f32 = 0.02;

pub enum News {
    Ask(Ask),
    Gone,
    Tell(Tell),
    Broken(Fault),
}

enum ToVoice {
    Say { hushes: u64, id: u64, text: String },
    Choose(&'static str),
    Rate(u16),
}

pub fn run(
    input: impl BufRead + Send + 'static,
    output: impl Write,
    devices: impl FnOnce() -> Box<dyn Devices> + Send + 'static,
    load: impl FnOnce(&Path, &str) -> Result<Brain>,
) {
    let (news, told) = channel();
    let asks = news.clone();
    let reader = thread::Builder::new()
        .name("asks".to_owned())
        .spawn(move || read(input, &asks));
    let mut window = Window { output, open: true };
    if reader.is_err() {
        window.fail(&Fault::Thread("the conversation"));
        return;
    }
    let Some(start) = first(&told, &mut window) else {
        return;
    };
    let brain = match load(&start.models, &start.voice) {
        Ok(brain) => brain,
        Err(fault) => return window.fail(&fault),
    };
    match Conversation::start(brain, devices, start, news) {
        Ok(conversation) => {
            window.tell(&Tell::Ready {
                version: TALK_VERSION,
                voices: forge_voice::helper::voices(),
            });
            conversation.run(&told, &mut window);
        }
        Err(fault) => window.fail(&fault),
    }
}

struct Start {
    models: PathBuf,
    voice: String,
    microphone: Option<String>,
    audible: bool,
}

fn read(input: impl BufRead, news: &Sender<News>) {
    for line in input.lines() {
        let Ok(line) = line else { break };
        if let Ok(ask) = serde_json::from_str(&line)
            && news.send(News::Ask(ask)).is_err()
        {
            return;
        }
    }
    let _ = news.send(News::Gone);
}

fn first(told: &Receiver<News>, window: &mut Window<impl Write>) -> Option<Start> {
    loop {
        match told.recv().ok()? {
            News::Ask(Ask::Start {
                version,
                models,
                voice,
                microphone,
                audible,
            }) => {
                if version != TALK_VERSION {
                    window.tell(&Tell::Failed {
                        why: "Forge and its voice are of different versions. Close Forge, open it again and let it finish updating.".to_owned(),
                    });
                    return None;
                }
                return Some(Start {
                    models,
                    voice: known_voice(&voice).to_owned(),
                    microphone,
                    audible,
                });
            }
            News::Gone | News::Ask(Ask::Bye) => return None,
            _ => {}
        }
    }
}

struct Window<W> {
    output: W,
    open: bool,
}

impl<W: Write> Window<W> {
    fn tell(&mut self, tell: &Tell) {
        let sent = serde_json::to_string(tell)
            .map_err(std::io::Error::from)
            .and_then(|line| writeln!(self.output, "{line}"))
            .and_then(|()| self.output.flush());
        self.open &= sent.is_ok();
    }

    fn fail(&mut self, fault: &Fault) {
        self.tell(&Tell::Failed { why: fault.plain() });
    }
}

struct Conversation {
    mouth: Arc<Mouth>,
    voice: Sender<ToVoice>,
    desk: Sender<Order>,
    ear_level: Arc<AtomicU32>,
}

fn watched(
    name: &'static str,
    news: &Sender<News>,
    work: impl FnOnce() -> Result<()> + Send + 'static,
) -> Result<()> {
    let news = news.clone();
    let run = move || {
        let done = std::panic::catch_unwind(std::panic::AssertUnwindSafe(work));
        if let Err(fault) = done.unwrap_or(Err(Fault::Thread(name))) {
            let _ = news.send(News::Broken(fault));
        }
    };
    thread::Builder::new()
        .name(name.to_owned())
        .spawn(run)
        .map(drop)
        .map_err(|_| Fault::Thread(name))
}

impl Conversation {
    fn start(
        brain: Brain,
        devices: impl FnOnce() -> Box<dyn Devices> + Send + 'static,
        start: Start,
        news: Sender<News>,
    ) -> Result<Self> {
        let mouth = Mouth::new(news.clone());
        let ear_level = Arc::new(AtomicU32::new(0));
        let (voice, sentences) = channel();
        let (desk, orders) = channel();
        let (ear, sounds) = channel();
        let (words, heard) = channel();

        let Brain {
            sense,
            hears,
            speaks,
        } = brain;
        let to_mouth = Arc::clone(&mouth);
        watched("voice", &news, move || speak(speaks, &sentences, &to_mouth))?;

        let (judged, frees, told) = (ear.clone(), Arc::clone(&mouth), news.clone());
        watched("words", &news, move || {
            write_down(hears, &heard, &judged, &frees, &told)
        })?;

        let (listens, level, told) = (Arc::clone(&mouth), Arc::clone(&ear_level), news.clone());
        watched("ear", &news, move || {
            Listening::new(sense, listens, words, told, level).run(&sounds);
            Ok(())
        })?;

        let (plays, told, again) = (Arc::clone(&mouth), news.clone(), desk.clone());
        watched("devices", &news, move || {
            let wishes = (start.audible, start.microphone);
            Desk::new(devices(), plays, ear, told, again, wishes).run(&orders);
            Ok(())
        })?;
        Ok(Self {
            mouth,
            voice,
            desk,
            ear_level,
        })
    }

    fn run(self, told: &Receiver<News>, window: &mut Window<impl Write>) {
        let mut shown = (0.0, 0.0);
        let mut next = Instant::now() + LEVELS_EVERY;
        while window.open {
            match told.recv_timeout(next.saturating_duration_since(Instant::now())) {
                Ok(News::Ask(Ask::Bye) | News::Gone) => return,
                Ok(News::Ask(ask)) => self.follow(ask),
                Ok(News::Tell(tell)) => window.tell(&tell),
                Ok(News::Broken(fault)) => return window.fail(&fault),
                Err(RecvTimeoutError::Disconnected) => return,
                Err(RecvTimeoutError::Timeout) => {}
            }
            if Instant::now() < next {
                continue;
            }
            next = Instant::now() + LEVELS_EVERY;
            let voice = self.mouth.level();
            let microphone = f32::from_bits(self.ear_level.load(Ordering::Relaxed));
            let moved = |now: f32, was: f32| {
                (now - was).abs() >= LEVEL_STEP || (now == 0.0) != (was == 0.0)
            };
            if moved(voice, shown.0) || moved(microphone, shown.1) {
                shown = (voice, microphone);
                window.tell(&Tell::Levels { voice, microphone });
            }
        }
    }

    fn follow(&self, ask: Ask) {
        match ask {
            Ask::Listen { on } => self.order(Order::Listen(on)),
            Ask::Microphone { id } => self.order(Order::Microphone(id)),
            Ask::Voice { id, rate_pct } => {
                let _ = self.voice.send(ToVoice::Rate(rate_pct));
                let _ = self.voice.send(ToVoice::Choose(known_voice(&id)));
            }
            Ask::Say { id, text } => {
                let hushes = self.mouth.expect();
                let _ = self.voice.send(ToVoice::Say { hushes, id, text });
            }
            Ask::Hush => self.mouth.hush(),
            Ask::Start { .. } | Ask::Bye => {}
        }
    }

    fn order(&self, order: Order) {
        let _ = self.desk.send(order);
    }
}

fn speak(mut voice: Box<dyn Speaks>, sentences: &Receiver<ToVoice>, mouth: &Mouth) -> Result<()> {
    let mut rate = 100;
    while let Ok(next) = sentences.recv() {
        match next {
            ToVoice::Rate(pct) => rate = pct.clamp(80, 125),
            ToVoice::Choose(id) => voice.choose(id)?,
            ToVoice::Say { hushes, id, text } => {
                if !mouth.begin(hushes, id) {
                    continue;
                }
                let mut stretch = Stretch::new(rate);
                let mut sound = Vec::new();
                voice.say(&text, &mut |made: &[f32]| {
                    sound.clear();
                    stretch.push(made, &mut sound);
                    mouth.give(hushes, &sound)
                })?;
                sound.clear();
                stretch.finish(&mut sound);
                mouth.give(hushes, &sound);
                mouth.end(hushes);
            }
        }
    }
    Ok(())
}

fn write_down(
    mut listener: Box<dyn Hears>,
    heard: &Receiver<ToWords>,
    ear: &Sender<ToEar>,
    mouth: &Mouth,
    news: &Sender<News>,
) -> Result<()> {
    let tell = |speech| {
        let _ = news.send(News::Tell(Tell::Hears { speech }));
    };
    let mut open = false;
    let mut shown = String::new();
    while let Ok(next) = heard.recv() {
        let words = match next {
            ToWords::Begin(sound) => {
                open = true;
                shown.clear();
                listener.begin()?;
                listener.hear(&sound)?
            }
            ToWords::More(sound) if open => listener.hear(&sound)?,
            ToWords::Judge { ask, sound } if open => {
                let finished = listener.is_finished(&sound)?;
                let _ = ear.send(ToEar::Judged { ask, finished });
                continue;
            }
            ToWords::Finish if open => {
                open = false;
                let words = listener.finish()?;
                tell(if words.is_empty() {
                    Speech::Nothing
                } else {
                    Speech::Said(words)
                });
                mouth.go_on();
                continue;
            }
            ToWords::Drop if open => {
                open = false;
                tell(Speech::Nothing);
                mouth.go_on();
                continue;
            }
            ToWords::More(_) | ToWords::Judge { .. } | ToWords::Finish | ToWords::Drop => continue,
        };
        if !words.is_empty() && words != shown {
            shown.clone_from(&words);
            tell(Speech::SoFar(words));
        }
    }
    Ok(())
}
