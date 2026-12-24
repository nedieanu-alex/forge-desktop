use std::any::Any;
use std::sync::Arc;
use std::sync::mpsc::{Receiver, RecvTimeoutError, Sender};
use std::time::Duration;

use forge_voice::talk::{Ear, Microphone, Tell};

use crate::ear::ToEar;
use crate::mouth::{Mouth, SilentClock};
use crate::talk::News;

const LOOK_AGAIN: Duration = Duration::from_secs(2);

pub type Opened = Box<dyn Any>;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Trouble {
    Missing,
    Unplugged,
    Refused,
    Busy,
    Other,
}

impl Trouble {
    pub fn plain(self) -> String {
        match self {
            Self::Missing => {
                "No microphone was found. Plug one in and Forge will hear you by itself."
            }
            Self::Unplugged => {
                "The microphone was unplugged. Plug it in again and Forge will go on by itself."
            }
            Self::Refused if cfg!(target_os = "macos") => {
                "macOS does not let Forge use the microphone. Allow it in System Settings > Privacy & Security > Microphone."
            }
            Self::Refused => {
                "Windows does not let Forge use the microphone. Turn on Settings > Privacy > Microphone > \"Let desktop apps access your microphone\"."
            }
            Self::Busy => {
                "Another program is using the microphone for itself. Close that program and Forge will hear you by itself."
            }
            Self::Other => {
                "The microphone did not start. Choose another one, or unplug it and plug it in again."
            }
        }
        .to_owned()
    }
}

#[derive(Clone)]
pub struct Hearing {
    session: u64,
    ear: Sender<ToEar>,
    orders: Sender<Order>,
}

impl Hearing {
    pub fn starts(&self, rate: u32) {
        let _ = self.ear.send(ToEar::Open {
            session: self.session,
            rate,
        });
    }

    pub fn hears(&self, mono: Vec<f32>) {
        let _ = self.ear.send(ToEar::Sound {
            session: self.session,
            sound: mono,
        });
    }

    pub fn fails(&self, trouble: Trouble) {
        let _ = self.orders.send(Order::EarFailed {
            session: self.session,
            trouble,
        });
    }
}

pub trait Devices {
    fn microphones(&mut self) -> Vec<Microphone>;
    fn default_microphone(&mut self) -> Option<String>;
    fn open_microphone(&mut self, id: &str, into: Hearing) -> Result<Opened, Trouble>;
    fn open_loudspeaker(
        &mut self,
        mouth: Arc<Mouth>,
        lost: Box<dyn Fn() + Send>,
    ) -> Result<Opened, String>;
}

pub enum Order {
    Listen(bool),
    Microphone(Option<String>),
    EarFailed { session: u64, trouble: Trouble },
    SoundLost,
}

pub struct Desk {
    devices: Box<dyn Devices>,
    mouth: Arc<Mouth>,
    ear: Sender<ToEar>,
    news: Sender<News>,
    orders: Sender<Order>,
    audible: bool,
    on: bool,
    wanted: Option<String>,
    session: u64,
    open: Option<(String, Opened)>,
    state: Ear,
    all: Option<Vec<Microphone>>,
    loudspeaker: Option<Opened>,
    silence: Option<SilentClock>,
    no_sound: bool,
}

impl Desk {
    pub fn new(
        devices: Box<dyn Devices>,
        mouth: Arc<Mouth>,
        ear: Sender<ToEar>,
        news: Sender<News>,
        orders: Sender<Order>,
        (audible, microphone): (bool, Option<String>),
    ) -> Self {
        Self {
            devices,
            mouth,
            ear,
            news,
            orders,
            audible,
            on: false,
            wanted: microphone,
            session: 0,
            open: None,
            state: Ear::Closed,
            all: None,
            loudspeaker: None,
            silence: None,
            no_sound: false,
        }
    }

    pub fn run(mut self, orders: &Receiver<Order>) {
        loop {
            self.look();
            match orders.recv_timeout(LOOK_AGAIN) {
                Ok(order) => self.follow(order),
                Err(RecvTimeoutError::Timeout) => {}
                Err(RecvTimeoutError::Disconnected) => return,
            }
        }
    }

    fn follow(&mut self, order: Order) {
        match order {
            Order::Listen(true) => self.on = true,
            Order::Listen(false) => {
                self.on = false;
                self.close(Ear::Closed);
            }
            Order::Microphone(id) => self.wanted = id,
            Order::EarFailed { session, trouble } => {
                if self.on && session == self.session && self.open.is_some() {
                    self.close(Ear::Trouble(trouble.plain()));
                }
            }
            Order::SoundLost => self.loudspeaker = None,
        }
    }

    fn look(&mut self) {
        self.look_at_loudspeaker();
        let all = self.devices.microphones();
        let target = self
            .wanted
            .clone()
            .filter(|id| all.iter().any(|m| m.id == *id))
            .or_else(|| self.devices.default_microphone())
            .or_else(|| all.first().map(|m| m.id.clone()));
        if self.all.as_ref() != Some(&all) {
            self.tell(Tell::Microphones { all: all.clone() });
            self.all = Some(all);
        }
        if !self.on {
            return;
        }
        if let Some((open, _)) = &self.open {
            if target.as_ref() == Some(open) {
                return;
            }
            if target.is_none() {
                self.close(Ear::Trouble(Trouble::Unplugged.plain()));
                return;
            }
        }
        let Some(target) = target else {
            if !matches!(self.state, Ear::Trouble(_)) {
                self.show(Ear::Trouble(Trouble::Missing.plain()));
            }
            return;
        };
        if self.open.is_some() || !matches!(self.state, Ear::Trouble(_)) {
            self.close(Ear::Opening);
        }
        self.session += 1;
        let into = Hearing {
            session: self.session,
            ear: self.ear.clone(),
            orders: self.orders.clone(),
        };
        match self.devices.open_microphone(&target, into) {
            Ok(opened) => {
                self.open = Some((target, opened));
                self.show(Ear::Open);
            }
            Err(trouble) => self.show(Ear::Trouble(trouble.plain())),
        }
    }

    fn look_at_loudspeaker(&mut self) {
        if self.audible && self.loudspeaker.is_none() {
            let orders = self.orders.clone();
            let lost = Box::new(move || {
                let _ = orders.send(Order::SoundLost);
            });
            let opened = self.devices.open_loudspeaker(Arc::clone(&self.mouth), lost);
            let trouble = opened.as_ref().err().cloned();
            if let Ok(opened) = opened {
                self.silence = None;
                self.loudspeaker = Some(opened);
            }
            if trouble.is_some() != self.no_sound {
                self.no_sound = trouble.is_some();
                self.tell(Tell::Sound { trouble });
            }
        }
        if self.loudspeaker.is_none() && self.silence.is_none() {
            self.silence = Some(SilentClock::start(Arc::clone(&self.mouth)));
        }
    }

    fn close(&mut self, state: Ear) {
        if self.open.take().is_some() {
            let _ = self.ear.send(ToEar::Close);
        }
        self.show(state);
    }

    fn show(&mut self, state: Ear) {
        if self.state != state {
            self.state = state.clone();
            self.tell(Tell::Ear { state });
        }
    }

    fn tell(&self, tell: Tell) {
        let _ = self.news.send(News::Tell(tell));
    }
}
