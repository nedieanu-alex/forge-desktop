//! Real-exe performance measurement.
//!
//! Every frame's UI time is recorded. Each 10 s with frames, a summary goes to the log; a frame
//! over budget is logged at once (rate-limited). Ctrl+Shift+F12 shows the same numbers live in
//! a small overlay. Nothing here repaints on its own: when the app is idle no frames run, which
//! is exactly what "idle repaints" should report.

use std::collections::VecDeque;
use std::time::{Duration, Instant};

const WINDOW: usize = 240;
pub const SLOW_FRAME: Duration = Duration::from_millis(16);
const SUMMARY_EVERY: Duration = Duration::from_secs(10);
const SLOW_LINES_PER_PERIOD: u32 = 5;

/// Percentiles of a set of frame times, in milliseconds.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct FrameStats {
    pub frames: usize,
    pub p50_ms: f64,
    pub p95_ms: f64,
    pub max_ms: f64,
}

/// Nearest-rank percentiles; an empty set gives zeros.
pub fn frame_stats(samples: impl IntoIterator<Item = Duration>) -> FrameStats {
    let mut ms: Vec<f64> = samples
        .into_iter()
        .map(|d| d.as_secs_f64() * 1000.0)
        .collect();
    if ms.is_empty() {
        return FrameStats::default();
    }
    ms.sort_by(f64::total_cmp);
    let rank = |p: f64| {
        let index = ((p * ms.len() as f64).ceil() as usize).clamp(1, ms.len()) - 1;
        ms[index]
    };
    FrameStats {
        frames: ms.len(),
        p50_ms: rank(0.50),
        p95_ms: rank(0.95),
        max_ms: ms[ms.len() - 1],
    }
}

pub struct PerfMeter {
    recent: VecDeque<Duration>,
    period: Vec<Duration>,
    period_start: Instant,
    period_inputs: u32,
    slow_lines: u32,
    frame_start: Option<Instant>,
    pub overlay: bool,
}

impl Default for PerfMeter {
    fn default() -> Self {
        Self {
            recent: VecDeque::with_capacity(WINDOW),
            period: Vec::new(),
            period_start: Instant::now(),
            period_inputs: 0,
            slow_lines: 0,
            frame_start: None,
            overlay: false,
        }
    }
}

impl PerfMeter {
    pub fn begin(&mut self, ctx: &egui::Context) {
        self.frame_start = Some(Instant::now());
        let (toggle, input) = ctx.input(|i| {
            (
                i.modifiers.ctrl && i.modifiers.shift && i.key_pressed(egui::Key::F12),
                !i.events.is_empty() || i.pointer.is_moving(),
            )
        });
        if toggle {
            self.overlay = !self.overlay;
            tracing::info!(on = self.overlay, "perf overlay toggled");
        }
        if input {
            self.period_inputs = self.period_inputs.saturating_add(1);
        }
    }

    /// Call last thing in the frame. `what` names the visible layout for slow-frame lines.
    pub fn end(&mut self, ctx: &egui::Context, what: &str) {
        let Some(start) = self.frame_start.take() else {
            return;
        };
        let took = start.elapsed();
        if self.recent.len() == WINDOW {
            self.recent.pop_front();
        }
        self.recent.push_back(took);
        self.period.push(took);
        if took > SLOW_FRAME && self.slow_lines < SLOW_LINES_PER_PERIOD {
            self.slow_lines += 1;
            tracing::warn!(ms = took.as_secs_f64() * 1000.0, view = what, "slow frame");
        }
        if self.period_start.elapsed() >= SUMMARY_EVERY {
            self.flush_summary();
        }
        if self.overlay {
            self.paint_overlay(ctx);
        }
    }

    fn flush_summary(&mut self) {
        let stats = frame_stats(self.period.drain(..));
        let secs = self.period_start.elapsed().as_secs_f64().max(0.001);
        tracing::info!(
            frames = stats.frames,
            fps = stats.frames as f64 / secs,
            frames_with_input = self.period_inputs,
            frames_without_input = stats.frames.saturating_sub(self.period_inputs as usize),
            p50_ms = stats.p50_ms,
            p95_ms = stats.p95_ms,
            max_ms = stats.max_ms,
            "frame summary"
        );
        self.period_start = Instant::now();
        self.period_inputs = 0;
        self.slow_lines = 0;
    }

    fn paint_overlay(&self, ctx: &egui::Context) {
        let stats = frame_stats(self.recent.iter().copied());
        egui::Area::new(egui::Id::unique("forge-perf-overlay"))
            .order(egui::Order::Tooltip)
            .anchor(egui::Align2::RIGHT_BOTTOM, egui::vec2(-12.0, -32.0))
            .interactable(false)
            .show(ctx, |ui| {
                egui::Frame::popup(ui.style()).show(ui, |ui| {
                    ui.label(
                        egui::RichText::new(format!(
                            "UI frame  p50 {:.2} ms  p95 {:.2} ms  max {:.2} ms\nlast {} frames  ·  Ctrl+Shift+F12 hides",
                            stats.p50_ms, stats.p95_ms, stats.max_ms, stats.frames
                        ))
                        .monospace()
                        .size(11.0),
                    );
                });
            });
    }
}

/// Log a daemon request that took long enough to be felt.
pub fn log_request(operation: &dyn std::fmt::Debug, took: Duration) {
    if took >= Duration::from_millis(50) {
        tracing::info!(
            ?operation,
            ms = took.as_secs_f64() * 1000.0,
            "slow daemon request"
        );
    }
}
