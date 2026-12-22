use egui::{Context, Event, Pos2, RawInput, Rect, Ui, Vec2, ViewportCommand, ViewportId, vec2};
use forge_core::ui_drive::{UiCall, UiError, UiReply};

use super::driver::{Answer, UiDriver};
use super::mark::DriveContext;
use super::tree::Tree;
use crate::Shell;

pub const MAX_PASSES: usize = 600;
const MIN_STEP_S: f64 = 1.0 / 60.0;
const MAX_STEP_S: f64 = 0.1;

pub trait Drivable {
    fn show(&mut self, ui: &mut Ui);
    fn drive_context(&self) -> DriveContext;
}

impl Drivable for Shell {
    fn show(&mut self, ui: &mut Ui) {
        Shell::show(self, ui);
    }

    fn drive_context(&self) -> DriveContext {
        Shell::drive_context(self)
    }
}

pub struct FnUi<F> {
    pub show: F,
    pub context: DriveContext,
}

impl<F: FnMut(&mut Ui)> FnUi<F> {
    pub fn new(show: F) -> Self {
        FnUi {
            show,
            context: DriveContext::default(),
        }
    }
}

impl<F: FnMut(&mut Ui)> Drivable for FnUi<F> {
    fn show(&mut self, ui: &mut Ui) {
        (self.show)(ui);
    }

    fn drive_context(&self) -> DriveContext {
        self.context.clone()
    }
}

pub struct HeadlessWindow<C: Drivable = Shell> {
    ctx: Context,
    content: C,
    driver: UiDriver,
    size: Vec2,
    time: f64,
    step: f64,
    focused: bool,
    next_call: u64,
    commands: Vec<ViewportCommand>,
    copied: Vec<String>,
    last_tree: Option<Tree>,
}

impl HeadlessWindow<Shell> {
    pub fn sample() -> Self {
        let ctx = Context::default();
        let shell = Shell::new_sample(&ctx);
        HeadlessWindow::new(ctx, shell, vec2(1440.0, 900.0))
    }

    pub fn shell_mut(&mut self) -> &mut Shell {
        &mut self.content
    }
}

impl<C: Drivable> HeadlessWindow<C> {
    pub fn new(ctx: Context, content: C, size: Vec2) -> Self {
        HeadlessWindow {
            ctx,
            content,
            driver: UiDriver::new(),
            size,
            time: 0.0,
            step: MIN_STEP_S,
            focused: true,
            next_call: 1,
            commands: Vec::new(),
            copied: Vec::new(),
            last_tree: None,
        }
    }

    pub fn with_screenshots(mut self) -> Self {
        self.driver = UiDriver::for_window();
        self
    }

    pub fn ctx(&self) -> &Context {
        &self.ctx
    }

    pub fn content(&self) -> &C {
        &self.content
    }

    pub fn content_mut(&mut self) -> &mut C {
        &mut self.content
    }

    pub fn last_tree(&self) -> Option<&Tree> {
        self.last_tree.as_ref()
    }

    pub fn time(&self) -> f64 {
        self.time
    }

    pub fn set_size(&mut self, size: Vec2) {
        self.size = size;
    }

    pub fn set_focused(&mut self, focused: bool) {
        self.focused = focused;
    }

    pub fn take_commands(&mut self) -> Vec<ViewportCommand> {
        std::mem::take(&mut self.commands)
    }

    pub fn take_copied(&mut self) -> Vec<String> {
        std::mem::take(&mut self.copied)
    }

    pub fn focus_control(&mut self, agent_id: &str) -> bool {
        let Some(node) = self
            .last_tree
            .as_ref()
            .and_then(|tree| tree.find_author(agent_id))
        else {
            return false;
        };
        let id = self.ctx.viewport(|viewport| {
            viewport
                .prev_pass
                .widgets
                .layers()
                .flat_map(|(_, widgets)| widgets.iter())
                .find(|widget| widget.id.value() == node)
                .map(|widget| widget.id)
        });
        match id {
            Some(id) => {
                self.ctx.memory_mut(|memory| memory.request_focus(id));
                true
            }
            None => false,
        }
    }

    pub fn frame(&mut self, events: Vec<Event>) -> Option<Answer> {
        self.time += self.step;
        let mut raw = RawInput {
            screen_rect: Some(Rect::from_min_size(Pos2::ZERO, self.size)),
            time: Some(self.time),
            focused: self.focused,
            events,
            ..Default::default()
        };
        self.driver.before_pass(&self.ctx, &mut raw);
        let content = &mut self.content;
        let mut out = self.ctx.run_ui(raw, |ui| content.show(ui));
        out.textures_delta.clear();
        self.last_tree = Tree::capture(&self.ctx, &out);
        self.copied
            .extend(
                out.platform_output
                    .commands
                    .iter()
                    .filter_map(|command| match command {
                        egui::OutputCommand::CopyText(text) => Some(text.clone()),
                        _ => None,
                    }),
            );
        let answer = self
            .driver
            .after_pass(&self.ctx, &mut out, &self.content.drive_context());
        if let Some(viewport) = out.viewport_output.remove(&ViewportId::ROOT) {
            self.step = viewport
                .repaint_delay
                .as_secs_f64()
                .clamp(MIN_STEP_S, MAX_STEP_S);
            self.commands.extend(viewport.commands);
        }
        answer
    }

    pub fn submit(&mut self, call: UiCall) -> Result<u64, UiError> {
        let id = self.next_call;
        self.next_call += 1;
        self.driver.submit(id, call)?;
        Ok(id)
    }

    pub fn finish(&mut self, id: u64) -> Result<UiReply, UiError> {
        for _ in 0..MAX_PASSES {
            if let Some((call, result)) = self.frame(Vec::new())
                && call == id
            {
                return result;
            }
        }
        Err(UiError::NotVisible)
    }

    pub fn call(&mut self, call: UiCall) -> Result<UiReply, UiError> {
        let id = self.submit(call)?;
        self.finish(id)
    }
}
