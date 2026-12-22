use std::collections::{BTreeMap, HashMap};
use std::path::{Component, Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::mpsc::{Receiver, Sender, channel};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::{Duration, Instant};

use egui::{ColorImage, Context, SizeHint, TextureHandle, TextureOptions};
use forge_core::ipc::PersonTarget;
use forge_core::ipc_m8::{ThemeCall, ThemeReply};
use forge_core::ipc_settings::SettingsView;
use forge_core::views_m8::IconSetView;
use serde_json::json;

use crate::agent::port::decode_view;
use crate::agent::{AgentPort, PortCommandId, PortEvent, PortOperation, PortOutcome};

const MAX_SVG_BYTES: u64 = 256 * 1024;
const SETTING_KEY: &str = "appearance.icons";
const NO_SET: &str = "none";
const RECHECK: Duration = Duration::from_secs(4);

struct Set {
    root: PathBuf,
    files: BTreeMap<String, PathBuf>,
    suffixes: BTreeMap<String, String>,
    stems: BTreeMap<String, String>,
}

enum Slot {
    Loading,
    Ready(TextureHandle),
    Failed,
}

struct Job {
    generation: u64,
    key: String,
    path: PathBuf,
    px: u32,
    ctx: Context,
}

struct Done {
    generation: u64,
    key: String,
    px: u32,
    image: Option<ColorImage>,
}

struct State {
    set: Option<Set>,
    generation: u64,
    slots: HashMap<u32, HashMap<String, Slot>>,
    jobs: Option<Sender<Job>>,
    done_tx: Sender<Done>,
    done_rx: Receiver<Done>,
    loads: Arc<AtomicUsize>,
}

pub struct FileIcons {
    state: Mutex<State>,
    loads: Arc<AtomicUsize>,
}

impl Default for FileIcons {
    fn default() -> Self {
        let (done_tx, done_rx) = channel();
        let loads = Arc::new(AtomicUsize::new(0));
        Self {
            state: Mutex::new(State {
                set: None,
                generation: 0,
                slots: HashMap::new(),
                jobs: None,
                done_tx,
                done_rx,
                loads: Arc::clone(&loads),
            }),
            loads,
        }
    }
}

impl FileIcons {
    fn lock(&self) -> Option<MutexGuard<'_, State>> {
        self.state.lock().ok()
    }

    pub fn is_active(&self) -> bool {
        self.lock().is_some_and(|state| state.set.is_some())
    }

    pub fn loads(&self) -> usize {
        self.loads.load(Ordering::Relaxed)
    }

    pub fn set_view(&self, view: Option<IconSetView>) {
        let root = view.as_ref().and_then(common_root);
        self.set_view_in(view, root);
    }

    pub fn set_view_in(&self, view: Option<IconSetView>, root: Option<PathBuf>) {
        let Some(mut state) = self.lock() else {
            return;
        };
        state.generation = state.generation.wrapping_add(1);
        state.slots.clear();
        state.set = match (view, root) {
            (Some(view), Some(root)) => Some(Set {
                root,
                files: view.files,
                suffixes: view.suffixes,
                stems: view.stems,
            }),
            _ => None,
        };
    }

    pub fn texture_for(&self, ctx: &Context, file_name: &str, size: f32) -> Option<TextureHandle> {
        let mut state = self.lock()?;
        state.drain(ctx);
        let px = (size * ctx.pixels_per_point()).round().max(1.0) as u32;
        let (key, path) = {
            let set = state.set.as_ref()?;
            let key = set.key_for(file_name)?;
            let path = set.path_of(key)?;
            (key.to_owned(), path)
        };
        match state.slots.get(&px).and_then(|slots| slots.get(&key)) {
            Some(Slot::Ready(texture)) => return Some(texture.clone()),
            Some(Slot::Loading | Slot::Failed) => return None,
            None => {}
        }
        state
            .slots
            .entry(px)
            .or_default()
            .insert(key.clone(), Slot::Loading);
        let job = Job {
            generation: state.generation,
            key,
            path,
            px,
            ctx: ctx.clone(),
        };
        state.submit(job);
        None
    }
}

impl State {
    fn drain(&mut self, ctx: &Context) {
        while let Ok(done) = self.done_rx.try_recv() {
            if done.generation != self.generation {
                continue;
            }
            let slot = match done.image {
                Some(image) => Slot::Ready(ctx.load_texture(
                    format!("file-icon:{}:{}", done.key, done.px),
                    image,
                    TextureOptions::LINEAR,
                )),
                None => Slot::Failed,
            };
            self.slots
                .entry(done.px)
                .or_default()
                .insert(done.key, slot);
        }
    }

    fn submit(&mut self, job: Job) {
        if self.jobs.is_none() {
            let (tx, rx) = channel::<Job>();
            let done = self.done_tx.clone();
            let loads = Arc::clone(&self.loads);
            let spawned = std::thread::Builder::new()
                .name("forge-file-icons".to_owned())
                .spawn(move || run_loader(&rx, &done, &loads));
            if spawned.is_err() {
                return;
            }
            self.jobs = Some(tx);
        }
        if let Some(jobs) = &self.jobs {
            let _ = jobs.send(job);
        }
    }
}

fn run_loader(jobs: &Receiver<Job>, done: &Sender<Done>, loads: &AtomicUsize) {
    while let Ok(job) = jobs.recv() {
        loads.fetch_add(1, Ordering::Relaxed);
        let image = rasterise(&job.path, job.px);
        let _ = done.send(Done {
            generation: job.generation,
            key: job.key,
            px: job.px,
            image,
        });
        job.ctx.request_repaint();
    }
}

fn rasterise(path: &Path, px: u32) -> Option<ColorImage> {
    let length = std::fs::metadata(path).ok()?.len();
    if length > MAX_SVG_BYTES {
        return None;
    }
    let bytes = std::fs::read(path).ok()?;
    egui_extras::image::load_svg_bytes_with_size(
        &bytes,
        SizeHint::Size {
            width: px,
            height: px,
            maintain_aspect_ratio: true,
        },
        &Default::default(),
    )
    .ok()
}

impl Set {
    fn key_for(&self, file_name: &str) -> Option<&str> {
        if let Some(key) = self.stems.get(file_name) {
            return Some(key);
        }
        let stem = file_name
            .rsplit_once('.')
            .map_or(file_name, |(stem, _)| stem);
        if let Some(key) = self.stems.get(stem) {
            return Some(key);
        }
        let mut rest = file_name.trim_start_matches('.');
        while let Some((_, tail)) = rest.split_once('.') {
            if let Some(key) = self.suffixes.get(tail) {
                return Some(key);
            }
            rest = tail;
        }
        None
    }

    fn path_of(&self, key: &str) -> Option<PathBuf> {
        let path = self.files.get(key)?;
        let inside = path.starts_with(&self.root)
            && path
                .components()
                .all(|part| !matches!(part, Component::ParentDir | Component::CurDir));
        let svg = path
            .extension()
            .and_then(|ext| ext.to_str())
            .is_some_and(|ext| ext.eq_ignore_ascii_case("svg"));
        (inside && svg).then(|| path.clone())
    }
}

fn common_root(view: &IconSetView) -> Option<PathBuf> {
    let mut paths = view.files.values();
    let mut root = paths.next()?.parent()?.to_path_buf();
    for path in paths {
        while !path.starts_with(&root) {
            if !root.pop() {
                return None;
            }
        }
    }
    Some(root)
}

#[derive(Default)]
pub struct IconFeed {
    pending: HashMap<PortCommandId, Ask>,
    due: Option<Instant>,
    asking: bool,
    loaded: Option<String>,
}

enum Ask {
    Setting,
    Set(String),
}

impl IconFeed {
    pub fn pump(&mut self, port: &mut dyn AgentPort, person: PersonTarget) {
        let now = Instant::now();
        if self.asking || self.due.is_some_and(|due| now < due) {
            return;
        }
        self.due = Some(now + RECHECK);
        self.asking = true;
        let id = port.read("settings", json!({}), person);
        self.pending.insert(id, Ask::Setting);
    }

    pub fn apply(&mut self, event: &PortEvent, port: &mut dyn AgentPort, icons: &FileIcons) {
        let PortEvent::Command {
            id,
            operation,
            result,
        } = event
        else {
            return;
        };
        if !matches!(operation, PortOperation::Read | PortOperation::Themes) {
            return;
        }
        let Some(ask) = self.pending.remove(id) else {
            return;
        };
        match ask {
            Ask::Setting => {
                self.asking = false;
                let Ok(PortOutcome::Read { outcome, .. }) = result else {
                    return;
                };
                let Ok(view) = decode_view::<SettingsView>(outcome) else {
                    return;
                };
                let name = view
                    .rows
                    .iter()
                    .find(|row| row.key == SETTING_KEY)
                    .and_then(|row| row.value.as_str())
                    .filter(|name| !name.is_empty() && *name != NO_SET)
                    .map(str::to_owned);
                self.follow(name, port, icons);
            }
            Ask::Set(name) => match result {
                Ok(PortOutcome::Themes {
                    reply: ThemeReply::IconSet(view),
                }) => {
                    icons.set_view(Some(view.clone()));
                    self.loaded = Some(name);
                }
                _ => {
                    icons.set_view(None);
                    self.loaded = None;
                }
            },
        }
    }

    fn follow(&mut self, name: Option<String>, port: &mut dyn AgentPort, icons: &FileIcons) {
        match name {
            None => {
                if self.loaded.take().is_some() || icons.is_active() {
                    icons.set_view(None);
                }
            }
            Some(name) => {
                let in_flight = self
                    .pending
                    .values()
                    .any(|ask| matches!(ask, Ask::Set(asked) if *asked == name));
                if self.loaded.as_deref() != Some(&name) && !in_flight {
                    let id = port.themes(ThemeCall::IconSet { name: name.clone() });
                    self.pending.insert(id, Ask::Set(name));
                }
            }
        }
    }
}
