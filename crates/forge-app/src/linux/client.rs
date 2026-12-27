//! The window's end of `forge web-host`: one process shared by the browser panes and the canvas.

use std::collections::{HashMap, VecDeque};
use std::io::{BufRead as _, BufReader, Write as _};
use std::path::PathBuf;
use std::process::{Child, ChildStdin, Stdio};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::mpsc;
use std::sync::{Arc, Mutex, MutexGuard, OnceLock, PoisonError};
use std::time::Duration;

use forge_paths::DataDir;
use forge_paths::fence::ProcessFence;
use serde_json::Value;
use tokio::sync::oneshot;
use winit::raw_window_handle::{HasWindowHandle, RawWindowHandle};

use super::wire::{Ask, Call, Tell};
use super::{NO_X_SERVER, missing_message, pages};

const START_WAIT: Duration = Duration::from_secs(20);

static DATA: OnceLock<DataDir> = OnceLock::new();
static REPAINT: OnceLock<egui::Context> = OnceLock::new();
static LINK: Mutex<Option<Arc<Link>>> = Mutex::new(None);
static CANVAS: Mutex<VecDeque<String>> = Mutex::new(VecDeque::new());

pub fn set_data_dir(data: &DataDir) {
    let _ = DATA.set(data.clone());
}

pub fn set_repaint(ctx: &egui::Context) {
    let _ = REPAINT.set(ctx.clone());
}

fn repaint() {
    if let Some(ctx) = REPAINT.get() {
        ctx.request_repaint();
    }
}

pub(super) fn locked<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

type Waiting = Mutex<HashMap<u64, oneshot::Sender<Result<Value, String>>>>;

pub struct Link {
    input: Mutex<ChildStdin>,
    waiting: Waiting,
    next: AtomicU64,
    dead: AtomicBool,
}

impl Link {
    pub fn send(&self, ask: &Ask) -> Result<(), String> {
        let line = serde_json::to_string(ask).map_err(|err| err.to_string())?;
        writeln!(locked(&self.input), "{line}")
            .map_err(|err| format!("the web view process stopped: {err}"))
    }

    pub fn call(&self, view: &str, call: Call) -> oneshot::Receiver<Result<Value, String>> {
        let id = self.next.fetch_add(1, Ordering::Relaxed);
        let (tx, rx) = oneshot::channel();
        locked(&self.waiting).insert(id, tx);
        let sent = self.send(&Ask::Call {
            id,
            view: view.to_owned(),
            call,
        });
        if let Err(error) = sent
            && let Some(tx) = locked(&self.waiting).remove(&id)
        {
            let _ = tx.send(Err(error));
        }
        rx
    }

    fn heard(&self, tell: Tell) {
        match tell {
            Tell::Reply { id, result } => {
                if let Some(tx) = locked(&self.waiting).remove(&id) {
                    let _ = tx.send(result);
                }
            }
            Tell::Page {
                view,
                profile,
                event,
            } => pages::happened(&view, &profile, event),
            Tell::Canvas { message } => {
                locked(&CANVAS).push_back(message);
                repaint();
            }
            Tell::Failed { view, error } => {
                tracing::warn!(target: "forge::webview", %view, %error, "web view not created");
                pages::failed(&view, error);
            }
            Tell::Ready | Tell::Missing { .. } => {}
        }
    }

    fn ended(&self) {
        self.dead.store(true, Ordering::Release);
        for (_, tx) in locked(&self.waiting).drain() {
            let _ = tx.send(Err("the web view process stopped".into()));
        }
        pages::all_lost();
        repaint();
    }
}

/// The running helper, if any. A dead one is not returned.
pub fn link() -> Option<Arc<Link>> {
    locked(&LINK)
        .clone()
        .filter(|link| !link.dead.load(Ordering::Acquire))
}

pub fn start() -> Result<Arc<Link>, String> {
    if let Some(link) = link() {
        return Ok(link);
    }
    if std::env::var_os("DISPLAY").is_none_or(|display| display.is_empty()) {
        return Err(NO_X_SERVER.to_owned());
    }
    let data = DATA.get().ok_or("the data folder is not known yet")?;
    let fence = ProcessFence::for_data(data).map_err(|err| err.to_string())?;
    let program = std::env::current_exe().map_err(|err| err.to_string())?;
    let mut child = fence
        .command(program)
        .arg("web-host")
        .env("GDK_BACKEND", "x11")
        // Forge places views in real pixels and zooms pages itself.
        .env("GDK_SCALE", "1")
        .env("GDK_DPI_SCALE", "1")
        .env("WEBKIT_DISABLE_DMABUF_RENDERER", "1")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .map_err(|err| format!("start the web view process: {err}"))?;
    let (Some(input), Some(output)) = (child.stdin.take(), child.stdout.take()) else {
        return Err("the web view process has no pipes".into());
    };
    let link = Arc::new(Link {
        input: Mutex::new(input),
        waiting: Mutex::default(),
        next: AtomicU64::new(1),
        dead: AtomicBool::new(false),
    });
    let (first_tx, first_rx) = mpsc::channel();
    let heard = link.clone();
    std::thread::Builder::new()
        .name("forge-web-host".into())
        .spawn(move || read(child, output, &heard, &first_tx))
        .map_err(|err| format!("start the web view process: {err}"))?;
    match first_rx.recv_timeout(START_WAIT) {
        Ok(Tell::Ready) => {
            *locked(&LINK) = Some(link.clone());
            Ok(link)
        }
        Ok(Tell::Missing { library }) => Err(missing_message(&library)),
        _ => Err("the web view process did not start".into()),
    }
}

fn read(
    mut child: Child,
    output: std::process::ChildStdout,
    link: &Link,
    first: &mpsc::Sender<Tell>,
) {
    let mut first = Some(first);
    for line in BufReader::new(output).lines() {
        let Ok(line) = line else {
            break;
        };
        // A library may print on the same pipe; only our own lines parse.
        let Ok(tell) = serde_json::from_str::<Tell>(&line) else {
            continue;
        };
        match first.take() {
            Some(first) => {
                let _ = first.send(tell);
            }
            None => link.heard(tell),
        }
    }
    link.ended();
    if let Err(error) = child.wait() {
        tracing::debug!(target: "forge::webview", %error, "web view process not reaped");
    }
}

pub fn take_canvas_messages() -> Vec<String> {
    locked(&CANVAS).drain(..).collect()
}

/// The X window of the Forge window, which the views become children of.
pub fn parent_window(frame: &eframe::Frame) -> Result<u64, String> {
    let handle = frame
        .window_handle()
        .map_err(|err| format!("the Forge window has no handle: {err}"))?;
    match handle.as_raw() {
        #[allow(clippy::useless_conversion)]
        RawWindowHandle::Xlib(window) => Ok(u64::from(window.window)),
        RawWindowHandle::Xcb(window) => Ok(u64::from(window.window.get())),
        _ => Err(NO_X_SERVER.to_owned()),
    }
}

/// The path of a profile the helper may use: inside `.forge/browser`, as on the other systems.
pub fn checked_profile(profile: &std::path::Path) -> Result<PathBuf, String> {
    if crate::webviews::is_forge_profile(profile) {
        Ok(profile.to_path_buf())
    } else {
        Err(format!(
            "refused a browser profile outside .forge: {}",
            profile.display()
        ))
    }
}
