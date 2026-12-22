use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU8, Ordering};
use std::sync::mpsc::{Receiver, TryRecvError, channel};
use std::sync::{Arc, OnceLock};
use std::time::{Duration, Instant};

use anyhow::Context as _;

/// Wall-clock limit after which the watchdog asks the window to close (exit code 2).
pub const WATCHDOG: Duration = Duration::from_secs(20);

/// After the watchdog asked the window to close, how long the event loop gets before the
/// watchdog thread ends the process itself.
pub const HARD_EXIT_GRACE: Duration = Duration::from_secs(3);

const PENDING: u8 = 0;
const DONE: u8 = 1;
const FAILED: u8 = 2;
const TIMED_OUT: u8 = 3;

#[derive(Clone, Debug)]
pub struct ScreenshotStatus(Arc<AtomicU8>);

impl ScreenshotStatus {
    pub fn is_failed(&self) -> bool {
        matches!(self.0.load(Ordering::SeqCst), FAILED | TIMED_OUT)
    }

    pub fn is_timed_out(&self) -> bool {
        self.0.load(Ordering::SeqCst) == TIMED_OUT
    }

    pub fn pending() -> Self {
        Self(Arc::new(AtomicU8::new(PENDING)))
    }

    pub fn finish(&self) {
        self.settle(DONE);
    }

    pub fn fail(&self) {
        self.settle(FAILED);
    }

    /// Record the outcome unless the status already left pending (a timed-out run stays timed out).
    fn settle(&self, outcome: u8) {
        let _ = self
            .0
            .compare_exchange(PENDING, outcome, Ordering::SeqCst, Ordering::SeqCst);
    }
}

pub type ContextSlot = Arc<OnceLock<egui::Context>>;

/// Start the wall-clock watchdog thread.
///
/// If the status is still pending after `timeout`, it is set to timed out, logged, and the window
/// is asked to close through `ctx` (`main` then returns exit code 2 after `run_native` returns,
/// so the log is flushed). If the process is still alive `grace` after that (event loop hung),
/// or there is no window to close, `hard_exit` runs (the real one calls `process::exit(2)`).
pub fn spawn_watchdog(
    timeout: Duration,
    grace: Duration,
    status: ScreenshotStatus,
    ctx: ContextSlot,
    hard_exit: impl FnOnce() + Send + 'static,
) -> std::thread::JoinHandle<()> {
    std::thread::spawn(move || {
        let start = Instant::now();
        while start.elapsed() < timeout {
            if status.0.load(Ordering::SeqCst) != PENDING {
                return;
            }
            let left = timeout.saturating_sub(start.elapsed());
            std::thread::sleep(left.min(Duration::from_millis(100)));
        }
        if status
            .0
            .compare_exchange(PENDING, TIMED_OUT, Ordering::SeqCst, Ordering::SeqCst)
            .is_err()
        {
            return;
        }
        tracing::error!("screenshot watchdog: no image after {timeout:?}; closing the window");
        if let Some(ctx) = ctx.get() {
            ctx.send_viewport_cmd(egui::ViewportCommand::Close);
            ctx.request_repaint();
            std::thread::sleep(grace);
            tracing::error!("screenshot watchdog: window still open after {grace:?}; exiting");
        }
        // Give the non-blocking log writer a moment to flush the last line, then exit.
        std::thread::sleep(Duration::from_millis(300));
        hard_exit();
    })
}

pub struct ScreenshotDriver {
    path: PathBuf,
    after_frames: u32,
    frames: u32,
    requested: bool,
    rx: Option<Receiver<Arc<egui::ColorImage>>>,
    status: ScreenshotStatus,
    ctx: ContextSlot,
}

impl ScreenshotDriver {
    pub fn new(path: PathBuf, after_frames: u32) -> Self {
        Self::with_watchdog(path, after_frames, WATCHDOG, HARD_EXIT_GRACE, || {
            std::process::exit(2)
        })
    }

    /// Like [`new`](Self::new) with an injectable timeout, grace period and last-resort exit.
    pub fn with_watchdog(
        path: PathBuf,
        after_frames: u32,
        timeout: Duration,
        grace: Duration,
        hard_exit: impl FnOnce() + Send + 'static,
    ) -> Self {
        let status = ScreenshotStatus(Arc::new(AtomicU8::new(PENDING)));
        let ctx: ContextSlot = Arc::new(OnceLock::new());
        spawn_watchdog(timeout, grace, status.clone(), ctx.clone(), hard_exit);
        Self {
            path,
            after_frames,
            frames: 0,
            requested: false,
            rx: None,
            status,
            ctx,
        }
    }

    /// Tell the watchdog which window to close (idempotent; `on_frame` also does it).
    pub fn attach(&self, ctx: &egui::Context) {
        let _ = self.ctx.set(ctx.clone());
    }

    pub fn status(&self) -> ScreenshotStatus {
        self.status.clone()
    }

    /// Call once per frame. Requests the screenshot at frame N, saves it when it arrives
    /// and then closes the window.
    pub fn on_frame(&mut self, ctx: &egui::Context) {
        self.attach(ctx);
        self.frames += 1;
        if !self.requested && self.frames >= self.after_frames {
            let (tx, rx) = channel();
            self.rx = Some(rx);
            self.requested = true;
            ctx.request_screenshot(move |image| {
                let _ = tx.send(image);
            });
        }
        let Some(rx) = &self.rx else {
            ctx.request_repaint();
            return;
        };
        match rx.try_recv() {
            Ok(image) => {
                match save_png(&image, &self.path) {
                    Ok(()) => {
                        let [w, h] = image.resolution();
                        tracing::info!(
                            path = %self.path.display(),
                            width = w,
                            height = h,
                            "screenshot saved"
                        );
                        self.status.settle(DONE);
                    }
                    Err(err) => {
                        tracing::error!("screenshot failed: {err:#}");
                        self.status.settle(FAILED);
                    }
                }
                self.rx = None;
                ctx.send_viewport_cmd(egui::ViewportCommand::Close);
            }
            Err(TryRecvError::Empty) => ctx.request_repaint(),
            Err(TryRecvError::Disconnected) => {
                self.status.settle(FAILED);
                ctx.send_viewport_cmd(egui::ViewportCommand::Close);
            }
        }
    }
}

pub fn save_png(image: &egui::ColorImage, path: &Path) -> anyhow::Result<()> {
    let [w, h] = image.resolution();
    let (w, h) = (
        u32::try_from(w).context("screenshot too wide")?,
        u32::try_from(h).context("screenshot too tall")?,
    );
    if let Some(parent) = path.parent().filter(|p| !p.as_os_str().is_empty()) {
        std::fs::create_dir_all(parent)
            .with_context(|| format!("cannot create {}", parent.display()))?;
    }
    image::save_buffer(path, image.as_raw(), w, h, image::ExtendedColorType::Rgba8)
        .with_context(|| format!("cannot write {}", path.display()))
}
