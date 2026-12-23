//! `forge --gallery <dir>`: one hidden window walks the scenes of `forge_ui::gallery` and saves a
//! PNG of each. No daemon, no network; it writes only into the folder and the data folder.

use std::path::{Path, PathBuf};
use std::sync::mpsc::{Receiver, TryRecvError, channel};
use std::sync::{Arc, OnceLock};
use std::time::Duration;

use forge_ui::gallery::{Env, Job, MAIN, Player, jobs};

use crate::screenshot::{ContextSlot, HARD_EXIT_GRACE, ScreenshotStatus, save_png, spawn_watchdog};

const BASE_WATCHDOG: Duration = Duration::from_secs(30);
const PER_SCENE: Duration = Duration::from_secs(4);
const RESIZE_FRAMES: u32 = 90;

enum Phase {
    Sizing { frames: u32 },
    Running(Box<Player>),
    Capturing(Box<Player>, Receiver<Arc<egui::ColorImage>>),
}

pub struct Gallery {
    dir: PathBuf,
    env: Env,
    jobs: Vec<Job>,
    next: usize,
    phase: Phase,
    failed: bool,
    status: ScreenshotStatus,
    ctx: ContextSlot,
    scale: f32,
}

pub fn watchdog_for(scenes: usize) -> Duration {
    BASE_WATCHDOG + PER_SCENE * u32::try_from(scenes).unwrap_or(u32::MAX)
}

impl Gallery {
    pub fn new(dir: PathBuf, work: PathBuf, scale: Option<f32>, only: Option<&str>) -> Self {
        let mut jobs = jobs();
        if scale.is_some() {
            jobs.retain(|job| job.size == MAIN || !job.scene.sizes.contains(&MAIN));
        }
        if let Some(only) = only {
            jobs.retain(|job| only.split(',').any(|part| job.scene.name.contains(part)));
        }
        let status = ScreenshotStatus::pending();
        let ctx: ContextSlot = Arc::new(OnceLock::new());
        spawn_watchdog(
            watchdog_for(jobs.len()),
            HARD_EXIT_GRACE,
            status.clone(),
            ctx.clone(),
            || std::process::exit(2),
        );
        Gallery {
            dir,
            env: Env::new(work),
            jobs,
            next: 0,
            phase: Phase::Sizing { frames: 0 },
            failed: false,
            status,
            ctx,
            scale: scale.map_or(1.0, |scale| scale.clamp(0.5, 3.0)),
        }
    }

    pub fn status(&self) -> ScreenshotStatus {
        self.status.clone()
    }

    pub fn attach(&self, ctx: &egui::Context) {
        let _ = self.ctx.set(ctx.clone());
    }

    fn player_mut(&mut self) -> Option<&mut Player> {
        match &mut self.phase {
            Phase::Running(player) | Phase::Capturing(player, _) => Some(player),
            Phase::Sizing { .. } => None,
        }
    }

    pub fn raw_input(&mut self, raw: &mut egui::RawInput) {
        if let Some(player) = self.player_mut() {
            player.before_pass(raw);
        }
    }

    pub fn output(&mut self, ctx: &egui::Context, out: &egui::FullOutput) {
        if let Some(player) = self.player_mut() {
            player.after_pass(ctx, out);
        }
    }

    pub fn ui(&mut self, ui: &mut egui::Ui) {
        let ctx = ui.ctx().clone();
        self.attach(&ctx);
        ctx.request_repaint();
        let Some(job) = self.jobs.get(self.next).copied() else {
            self.finish(&ctx);
            return;
        };
        self.phase = match std::mem::replace(&mut self.phase, Phase::Sizing { frames: 0 }) {
            Phase::Sizing { frames } => self.size_window(&ctx, &job, frames),
            Phase::Running(mut player) => {
                player.show(ui);
                if player.done() {
                    for problem in player.problems() {
                        tracing::warn!(scene = %job.file(), "{problem}");
                    }
                    let (tx, rx) = channel();
                    ctx.request_screenshot(move |image| {
                        let _ = tx.send(image);
                    });
                    Phase::Capturing(player, rx)
                } else {
                    Phase::Running(player)
                }
            }
            Phase::Capturing(mut player, rx) => {
                player.show(ui);
                match rx.try_recv() {
                    Ok(image) => {
                        self.save(&job, &image);
                        Phase::Sizing { frames: 0 }
                    }
                    Err(TryRecvError::Empty) => Phase::Capturing(player, rx),
                    Err(TryRecvError::Disconnected) => {
                        self.failed = true;
                        self.next += 1;
                        Phase::Sizing { frames: 0 }
                    }
                }
            }
        };
    }

    fn size_window(&mut self, ctx: &egui::Context, job: &Job, frames: u32) -> Phase {
        ctx.set_zoom_factor(self.scale);
        let size = job.window();
        let now = ctx.content_rect().size();
        if (now - size).abs().max_elem() < 1.5 || frames > RESIZE_FRAMES {
            if frames > RESIZE_FRAMES {
                tracing::warn!(scene = %job.file(), "window did not reach {size:?}, got {now:?}");
            }
            ctx.memory_mut(|memory| *memory = egui::Memory::default());
            ctx.set_zoom_factor(self.scale);
            return Phase::Running(Box::new(Player::new(ctx, job, &self.env)));
        }
        ctx.send_viewport_cmd(egui::ViewportCommand::InnerSize(size));
        Phase::Sizing { frames: frames + 1 }
    }

    fn save(&mut self, job: &Job, image: &egui::ColorImage) {
        let path = self.dir.join(format!("{}.png", job.file()));
        match save_png(image, &path) {
            Ok(()) => tracing::info!(path = %path.display(), "scene saved"),
            Err(err) => {
                tracing::error!("scene {} failed: {err:#}", job.file());
                self.failed = true;
            }
        }
        self.next += 1;
    }

    fn finish(&mut self, ctx: &egui::Context) {
        if self.failed {
            self.status.fail();
        } else {
            self.status.finish();
        }
        ctx.send_viewport_cmd(egui::ViewportCommand::Close);
    }
}

pub fn work_dir(data: Option<&Path>, out: &Path) -> PathBuf {
    data.map_or_else(|| out.join("_work"), |data| data.join("gallery-project"))
}
