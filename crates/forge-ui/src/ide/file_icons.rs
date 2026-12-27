mod builtin;

use std::collections::{BTreeMap, HashMap};
use std::path::{Component, Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::mpsc::{Receiver, Sender, channel};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::{Duration, Instant};

use egui::emath::GuiRounding as _;
use egui::{ColorImage, Context, Painter, Pos2, Rect, SizeHint, TextureHandle, TextureOptions};
use forge_core::ipc::PersonTarget;
use forge_core::ipc_m8::{ThemeCall, ThemeReply};
use forge_core::ipc_settings::SettingsView;
use forge_core::settings::{APPEARANCE_ICONS, ICONS_FORGE, ICONS_NONE};
use forge_core::views_m8::IconSetView;
use serde_json::json;

use crate::agent::port::decode_view;
use crate::agent::{AgentPort, PortCommandId, PortEvent, PortOperation, PortOutcome};
use crate::theme::{IMAGE_UNTINTED, Theme};
pub use builtin::Glyph;

const MAX_SVG_BYTES: u64 = 256 * 1024;
const DEFAULT_KEY: &str = "default";
// A NUL cannot come from a set's JSON keys by accident, so these never shadow one.
const FOLDER_KEY: &str = "\0folder";
const FOLDER_OPEN_KEY: &str = "\0folder-open";
const RECHECK: Duration = Duration::from_secs(4);

struct Set {
    root: PathBuf,
    files: BTreeMap<String, PathBuf>,
    suffixes: BTreeMap<String, String>,
    stems: BTreeMap<String, String>,
    folder: Option<PathBuf>,
    folder_open: Option<PathBuf>,
}

enum Mode {
    /// The choice is not read yet: rows keep the room and draw nothing.
    Unread,
    Forge,
    Off,
    Set(Set),
}

/// What a row shows an icon for.
#[derive(Clone, Copy, Debug)]
pub enum Entry<'a> {
    File(&'a str),
    Folder { open: bool },
}

enum Slot {
    Loading,
    Ready(TextureHandle),
    Failed,
}

enum Id {
    Set(String),
    Forge(Glyph),
}

enum Source {
    File(PathBuf),
    BuiltIn(&'static [u8]),
}

struct Job {
    generation: u64,
    id: Id,
    source: Source,
    px: u32,
    ctx: Context,
}

struct Done {
    generation: u64,
    id: Id,
    px: u32,
    image: Option<ColorImage>,
}

struct State {
    mode: Mode,
    generation: u64,
    set_slots: HashMap<u32, HashMap<String, Slot>>,
    forge_slots: HashMap<(Glyph, u32), Slot>,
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
                mode: Mode::Unread,
                generation: 0,
                set_slots: HashMap::new(),
                forge_slots: HashMap::new(),
                jobs: None,
                done_tx,
                done_rx,
                loads: Arc::clone(&loads),
            }),
            loads,
        }
    }
}

impl std::fmt::Debug for FileIcons {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("FileIcons").finish_non_exhaustive()
    }
}

impl FileIcons {
    fn lock(&self) -> Option<MutexGuard<'_, State>> {
        self.state.lock().ok()
    }

    /// False only with `appearance.icons` set to `none`.
    pub fn is_active(&self) -> bool {
        self.lock()
            .is_some_and(|state| !matches!(state.mode, Mode::Off))
    }

    /// Whether folders get an icon too: an imported set may name none.
    pub fn has_folders(&self) -> bool {
        self.lock().is_some_and(|state| match &state.mode {
            Mode::Unread | Mode::Forge => true,
            Mode::Off => false,
            Mode::Set(set) => set.folder.is_some() || set.folder_open.is_some(),
        })
    }

    pub fn loads(&self) -> usize {
        self.loads.load(Ordering::Relaxed)
    }

    pub fn use_forge(&self) {
        if let Some(mut state) = self.lock()
            && !matches!(state.mode, Mode::Forge)
        {
            state.switch(Mode::Forge);
        }
    }

    pub fn use_none(&self) {
        if let Some(mut state) = self.lock()
            && !matches!(state.mode, Mode::Off)
        {
            state.switch(Mode::Off);
        }
    }

    pub fn use_set(&self, view: IconSetView) {
        let root = common_root(&view);
        self.use_set_in(view, root);
    }

    /// A set with no usable file in it leaves Forge's own icons on.
    pub fn use_set_in(&self, view: IconSetView, root: Option<PathBuf>) {
        let Some(mut state) = self.lock() else {
            return;
        };
        state.switch(match root {
            Some(root) => Mode::Set(Set {
                root,
                files: view.files,
                suffixes: view.suffixes,
                stems: view.stems,
                folder: view.folder,
                folder_open: view.folder_open,
            }),
            None => Mode::Forge,
        });
    }

    /// Draws the icon with its left edge at `at.x`, centred on `at.y`, on whole pixels.
    /// Nothing is drawn while it is still loading.
    pub fn paint(
        &self,
        painter: &Painter,
        theme: &Theme,
        entry: Entry<'_>,
        at: Pos2,
        size: f32,
        dim: bool,
    ) {
        let ctx = painter.ctx();
        let scale = ctx.pixels_per_point();
        let px = pixels(size, scale);
        let Some(mut state) = self.lock() else {
            return;
        };
        let Some((texture, glyph)) = state.find(ctx, entry, px) else {
            return;
        };
        let tint = match glyph {
            Some(_) if dim => theme.colors.text_disabled,
            Some(glyph) => glyph.tint(theme),
            None if dim => IMAGE_UNTINTED.gamma_multiply(0.5),
            None => IMAGE_UNTINTED,
        };
        let side = px as f32 / scale;
        let min = Pos2::new(at.x, at.y - side / 2.0).round_to_pixels(scale);
        painter.image(
            texture,
            Rect::from_min_size(min, egui::vec2(side, side)),
            Rect::from_min_max(Pos2::ZERO, Pos2::new(1.0, 1.0)),
            tint,
        );
    }

    pub fn texture_for(
        &self,
        ctx: &Context,
        file_name: &str,
        size: f32,
    ) -> Option<egui::TextureId> {
        let px = pixels(size, ctx.pixels_per_point());
        let mut state = self.lock()?;
        state
            .find(ctx, Entry::File(file_name), px)
            .map(|(texture, _)| texture)
    }
}

fn pixels(size: f32, scale: f32) -> u32 {
    (size * scale).round().max(1.0) as u32
}

impl State {
    fn switch(&mut self, mode: Mode) {
        self.generation = self.generation.wrapping_add(1);
        self.set_slots.clear();
        self.mode = mode;
    }

    /// The texture, and the glyph when it is one of Forge's own. Asks the loader for a missing
    /// one; a frame that finds it loaded allocates nothing.
    fn find(
        &mut self,
        ctx: &Context,
        entry: Entry<'_>,
        px: u32,
    ) -> Option<(egui::TextureId, Option<Glyph>)> {
        self.drain(ctx);
        let (id, source) = match &self.mode {
            Mode::Unread | Mode::Off => return None,
            Mode::Forge => {
                let glyph = match entry {
                    Entry::File(name) => Glyph::for_file(name),
                    Entry::Folder { open: false } => Glyph::Folder,
                    Entry::Folder { open: true } => Glyph::FolderOpen,
                };
                match self.forge_slots.get(&(glyph, px)) {
                    Some(Slot::Ready(texture)) => return Some((texture.id(), Some(glyph))),
                    Some(Slot::Loading | Slot::Failed) => return None,
                    None => {}
                }
                self.forge_slots.insert((glyph, px), Slot::Loading);
                (Id::Forge(glyph), Source::BuiltIn(glyph.svg()))
            }
            Mode::Set(set) => {
                let key = match entry {
                    Entry::File(name) => set.key_for(name)?,
                    Entry::Folder { open: false } => FOLDER_KEY,
                    Entry::Folder { open: true } => FOLDER_OPEN_KEY,
                };
                match self.set_slots.get(&px).and_then(|slots| slots.get(key)) {
                    Some(Slot::Ready(texture)) => return Some((texture.id(), None)),
                    Some(Slot::Loading | Slot::Failed) => return None,
                    None => {}
                }
                let slots = self.set_slots.entry(px).or_default();
                let Some(path) = set.path_of(key) else {
                    slots.insert(key.to_owned(), Slot::Failed);
                    return None;
                };
                slots.insert(key.to_owned(), Slot::Loading);
                (Id::Set(key.to_owned()), Source::File(path))
            }
        };
        let job = Job {
            generation: self.generation,
            id,
            source,
            px,
            ctx: ctx.clone(),
        };
        self.submit(job);
        None
    }

    fn drain(&mut self, ctx: &Context) {
        while let Ok(done) = self.done_rx.try_recv() {
            if matches!(done.id, Id::Set(_)) && done.generation != self.generation {
                continue;
            }
            let load = |name: String, image| {
                Slot::Ready(ctx.load_texture(name, image, TextureOptions::LINEAR))
            };
            match done.id {
                Id::Set(key) => {
                    let slot = done.image.map_or(Slot::Failed, |image| {
                        load(format!("file-icon:{key}:{}", done.px), image)
                    });
                    self.set_slots.entry(done.px).or_default().insert(key, slot);
                }
                Id::Forge(glyph) => {
                    let slot = done.image.map_or(Slot::Failed, |image| {
                        load(format!("file-icon:forge:{glyph:?}:{}", done.px), image)
                    });
                    self.forge_slots.insert((glyph, done.px), slot);
                }
            }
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
        let image = match &job.source {
            Source::File(path) => read_capped(path).and_then(|bytes| rasterise(&bytes, job.px)),
            Source::BuiltIn(bytes) => rasterise(bytes, job.px),
        };
        let _ = done.send(Done {
            generation: job.generation,
            id: job.id,
            px: job.px,
            image,
        });
        job.ctx.request_repaint();
    }
}

fn read_capped(path: &Path) -> Option<Vec<u8>> {
    let length = std::fs::metadata(path).ok()?.len();
    if length > MAX_SVG_BYTES {
        return None;
    }
    std::fs::read(path).ok()
}

fn rasterise(bytes: &[u8], px: u32) -> Option<ColorImage> {
    egui_extras::image::load_svg_bytes_with_size(
        bytes,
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
        self.files
            .get_key_value(DEFAULT_KEY)
            .map(|(key, _)| key.as_str())
    }

    fn path_of(&self, key: &str) -> Option<PathBuf> {
        let path = match key {
            FOLDER_KEY => self.folder.as_ref()?,
            FOLDER_OPEN_KEY => self.folder_open.as_ref().or(self.folder.as_ref())?,
            _ => self.files.get(key)?,
        };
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
    let mut paths = view
        .files
        .values()
        .chain(&view.folder)
        .chain(&view.folder_open);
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
                    .find(|row| row.key == APPEARANCE_ICONS)
                    .and_then(|row| row.value.as_str())
                    .unwrap_or(ICONS_FORGE);
                self.follow(name, port, icons);
            }
            Ask::Set(name) => match result {
                Ok(PortOutcome::Themes {
                    reply: ThemeReply::IconSet(view),
                }) => {
                    icons.use_set(view.clone());
                    self.loaded = Some(name);
                }
                _ => {
                    icons.use_forge();
                    self.loaded = None;
                }
            },
        }
    }

    fn follow(&mut self, name: &str, port: &mut dyn AgentPort, icons: &FileIcons) {
        match name {
            ICONS_NONE => {
                self.loaded = None;
                icons.use_none();
            }
            ICONS_FORGE | "" => {
                self.loaded = None;
                icons.use_forge();
            }
            name => {
                let in_flight = self
                    .pending
                    .values()
                    .any(|ask| matches!(ask, Ask::Set(asked) if asked == name));
                if self.loaded.as_deref() != Some(name) && !in_flight {
                    let name = name.to_owned();
                    let id = port.themes(ThemeCall::IconSet { name: name.clone() });
                    self.pending.insert(id, Ask::Set(name));
                }
            }
        }
    }
}
