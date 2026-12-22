use std::collections::VecDeque;

use egui::{
    Context, Event, FullOutput, Key, Modifiers, MouseWheelSource, MouseWheelUnit, PointerButton,
    RawInput, TouchPhase, Ui, vec2,
};

use super::{Env, Job, Step};
use crate::drive::Tree;
use crate::{Shell, ShellOutput};

const SETTLE_FRAMES: u32 = 20;
const FIND_TRIES: u32 = 30;

/// Runs one scene: builds its shell, feeds the scene's steps as input events frame by frame and
/// reports when the screen has settled.
pub struct Player {
    shell: Shell,
    env: Env,
    steps: VecDeque<Step>,
    frames: VecDeque<Vec<Event>>,
    tree: Option<Tree>,
    tries: u32,
    quiet: u32,
    problems: Vec<String>,
    out: Option<ShellOutput>,
}

fn key_frames(key: Key, modifiers: Modifiers) -> [Vec<Event>; 2] {
    let event = |pressed| Event::Key {
        key,
        physical_key: Some(key),
        pressed,
        repeat: false,
        modifiers,
    };
    [vec![event(true)], vec![event(false)]]
}

impl Player {
    pub fn new(ctx: &Context, job: &Job, env: &Env) -> Self {
        ctx.enable_accesskit();
        Player {
            shell: job.build_shell(ctx, env),
            env: env.clone(),
            steps: job.scene.steps.iter().copied().collect(),
            frames: VecDeque::from([
                vec![Event::PointerButton {
                    pos: egui::Pos2::ZERO,
                    button: PointerButton::Primary,
                    pressed: false,
                    modifiers: Modifiers::NONE,
                }],
                vec![Event::PointerGone],
            ]),
            tree: None,
            tries: 0,
            quiet: 0,
            problems: Vec::new(),
            out: None,
        }
    }

    pub fn skip_steps(&mut self) {
        self.steps.clear();
    }

    pub fn shell(&self) -> &Shell {
        &self.shell
    }

    pub fn shell_mut(&mut self) -> &mut Shell {
        &mut self.shell
    }

    pub fn output(&self) -> Option<&ShellOutput> {
        self.out.as_ref()
    }

    pub fn tree(&self) -> Option<&Tree> {
        self.tree.as_ref()
    }

    pub fn problems(&self) -> &[String] {
        &self.problems
    }

    pub fn done(&self) -> bool {
        self.steps.is_empty() && self.frames.is_empty() && self.quiet >= SETTLE_FRAMES
    }

    pub fn before_pass(&mut self, raw: &mut RawInput) {
        raw.focused = true;
        if self.frames.is_empty() {
            self.refill();
        }
        match self.frames.pop_front() {
            Some(events) => {
                self.quiet = 0;
                raw.events.extend(events);
            }
            None if crate::lazy_fonts::busy() => self.quiet = 0,
            None => self.quiet += 1,
        }
    }

    pub fn show(&mut self, ui: &mut Ui) {
        self.out = Some(self.shell.show(ui));
    }

    pub fn after_pass(&mut self, ctx: &Context, out: &FullOutput) {
        self.tree = Tree::capture(ctx, out);
    }

    fn refill(&mut self) {
        let Some(step) = self.steps.pop_front() else {
            return;
        };
        match step {
            Step::Frames(count) => self.frames.extend((0..count).map(|_| Vec::new())),
            Step::Key(key, modifiers) => {
                self.frames.extend(key_frames(key, modifiers));
                self.frames.extend([Vec::new(), Vec::new()]);
            }
            Step::Text(text) => {
                self.frames.push_back(vec![Event::Text(text.to_owned())]);
                self.frames.extend([Vec::new(), Vec::new()]);
            }
            Step::Click(id) | Step::Hover(id) | Step::Press(id) => self.point(step, id),
            Step::Scroll(points) => {
                let centre = self
                    .tree
                    .as_ref()
                    .map_or_else(Default::default, |tree| tree.screen().center());
                self.frames.push_back(vec![
                    Event::PointerMoved(centre),
                    Event::MouseWheel {
                        unit: MouseWheelUnit::Point,
                        delta: vec2(0.0, -points),
                        phase: TouchPhase::Move,
                        source: MouseWheelSource::Unknown,
                        modifiers: Modifiers::NONE,
                    },
                ]);
                self.frames.extend((0..30).map(|_| Vec::new()));
            }
            Step::Call(call) => {
                call(&mut self.shell, &self.env);
                self.frames.push_back(Vec::new());
            }
        }
    }

    fn point(&mut self, step: Step, id: &'static str) {
        let target = self.tree.as_ref().and_then(|tree| {
            let node = tree.find_author(id)?;
            tree.bounds(node)
                .map(|rect| rect.intersect(tree.screen()).center())
        });
        let Some(pos) = target else {
            self.tries += 1;
            if self.tries > FIND_TRIES {
                self.tries = 0;
                self.problems.push(format!("control {id} never appeared"));
            } else {
                self.steps.push_front(step);
                self.frames.push_back(Vec::new());
            }
            return;
        };
        self.tries = 0;
        let button = |pressed| Event::PointerButton {
            pos,
            button: PointerButton::Primary,
            pressed,
            modifiers: Modifiers::NONE,
        };
        self.frames.push_back(vec![Event::PointerMoved(pos)]);
        match step {
            Step::Hover(_) => {}
            Step::Press(_) => self.frames.push_back(vec![button(true)]),
            _ => self
                .frames
                .extend([vec![button(true)], vec![button(false)]]),
        }
        self.frames.extend([Vec::new(), Vec::new(), Vec::new()]);
    }
}
