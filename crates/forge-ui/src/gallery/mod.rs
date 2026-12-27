//! Named screens for the hidden `forge --gallery` run and the headless layout scan.
//!
//! Both walk the same list: a scene is a name, window sizes, themes, a state built from sample
//! data and a few input steps. Nothing here runs unless one of them asks.

pub(crate) mod assistant;
mod data;
pub mod kit_sheet;
mod player;
mod scenes;
mod seed;
mod talk;

/// The Brain pages and chat the pictures show, for tests too.
pub use data::brain as brain_sample;

use std::path::PathBuf;

use egui::{Context, Key, Modifiers, Vec2, vec2};

pub use player::Player;
pub use scenes::SCENES;

use crate::Shell;
use crate::theme::Theme;

#[derive(Clone, Copy, Debug)]
pub enum Step {
    Frames(u32),
    Key(Key, Modifiers),
    Text(&'static str),
    Click(&'static str),
    Hover(&'static str),
    Press(&'static str),
    Scroll(f32),
    Call(fn(&mut Shell, &Env)),
}

pub type Size = (u16, u16);

pub const MAIN: Size = (1280, 720);
pub const SMALL: Size = (1024, 640);
pub const LARGE: Size = (1920, 1080);

pub const THREE: &[Size] = &[MAIN, SMALL, LARGE];
pub const ONE: &[Size] = &[MAIN];

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Themes {
    Dark,
    Both,
    Every,
}

pub struct Scene {
    pub name: &'static str,
    pub sizes: &'static [Size],
    pub themes: Themes,
    pub setup: fn(&mut Shell, &Env, usize),
    pub steps: &'static [Step],
    pub arg: usize,
    pub real: bool,
}

#[derive(Clone, Debug)]
pub struct Env {
    pub work: PathBuf,
    written: std::sync::Arc<std::sync::Once>,
    log: Option<crate::agent::FakeLog>,
    port_taken: std::sync::Arc<std::sync::atomic::AtomicBool>,
}

impl Env {
    pub fn new(work: impl Into<PathBuf>) -> Self {
        Env {
            work: work.into(),
            written: std::sync::Arc::default(),
            log: None,
            port_taken: std::sync::Arc::default(),
        }
    }

    pub fn with_log(mut self, log: crate::agent::FakeLog) -> Self {
        self.log = Some(log);
        self
    }

    pub fn fake_port(&self) -> crate::agent::FakePort {
        self.port_taken
            .store(true, std::sync::atomic::Ordering::SeqCst);
        let port = crate::agent::FakePort::new();
        match &self.log {
            Some(log) => port.with_log(log.clone()),
            None => port,
        }
    }

    pub fn port_taken(&self) -> bool {
        self.port_taken.load(std::sync::atomic::Ordering::SeqCst)
    }

    pub fn project(&self) -> PathBuf {
        let root = self.work.join("acmeweb-v2");
        self.written.call_once(|| data::write_project(&root));
        root
    }
}

#[derive(Clone, Copy)]
pub struct Job {
    pub scene: &'static Scene,
    pub size: Size,
    pub light: bool,
}

impl Job {
    pub fn file(&self) -> String {
        let theme = if self.light { "light" } else { "dark" };
        format!(
            "{}_{}x{}_{theme}",
            self.scene.name, self.size.0, self.size.1
        )
    }

    pub fn window(&self) -> Vec2 {
        vec2(f32::from(self.size.0), f32::from(self.size.1))
    }

    pub fn theme(&self) -> Theme {
        if self.light {
            Theme::forge_light()
        } else {
            Theme::forge_dark()
        }
    }

    pub fn build_shell(&self, ctx: &Context, env: &Env) -> Shell {
        let mut shell = if self.scene.real {
            real_shell(ctx, env)
        } else {
            Shell::new_sample(ctx)
        };
        if self.light {
            shell.pin_theme_for_gallery(ctx, self.theme());
        }
        (self.scene.setup)(&mut shell, env, self.scene.arg);
        shell
    }
}

pub fn jobs() -> Vec<Job> {
    let mut jobs = Vec::new();
    for scene in SCENES {
        for &size in scene.sizes {
            jobs.push(Job {
                scene,
                size,
                light: false,
            });
            let light = match scene.themes {
                Themes::Dark => false,
                Themes::Both => size == MAIN,
                Themes::Every => true,
            };
            if light {
                jobs.push(Job {
                    scene,
                    size,
                    light: true,
                });
            }
        }
    }
    jobs
}

fn real_shell(ctx: &Context, env: &Env) -> Shell {
    let mut shell = Shell::new(ctx);
    shell.set_port(Box::new(env.fake_port()));
    let state = shell.agent_state_mut();
    *state = crate::sample::sample_state();
    state.apply(&crate::agent::PortEvent::Connection(
        crate::agent::PortConnection::Connected { pid: 1 },
    ));
    shell
}
