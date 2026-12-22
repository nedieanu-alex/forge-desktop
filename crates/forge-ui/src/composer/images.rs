//! Image attachments in the composer: pasted, dropped or picked images are vetted and stored
//! off the UI thread; thumbnails are decoded off the UI thread too.

use std::collections::{HashMap, HashSet};
use std::io::Cursor;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, PoisonError};

use egui::{
    ColorImage, Context, CornerRadius, Pos2, Rect, RichText, Sense, Stroke, StrokeKind,
    TextureHandle, TextureOptions, Ui, vec2,
};

use forge_core::SessionId;
use forge_core::attach::{AttachError, check_count, check_image, check_image_size, is_image_path};

use crate::drive::AgentControl;
use crate::theme::{Theme, font_regular};

static PROJECT_ROOT: Mutex<Option<PathBuf>> = Mutex::new(None);
static SEQUENCE: AtomicU64 = AtomicU64::new(0);

/// The open project's folder: where stored images live and how relative paths resolve.
pub fn set_project_root(root: Option<PathBuf>) {
    *PROJECT_ROOT.lock().unwrap_or_else(PoisonError::into_inner) = root;
}

pub fn project_root() -> Option<PathBuf> {
    PROJECT_ROOT
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .clone()
}

pub fn scope_name(session: SessionId) -> String {
    if session.0 == 0 {
        "draft".to_owned()
    } else {
        format!("s{}", session.0)
    }
}

fn next_stamp() -> String {
    let seq = SEQUENCE.fetch_add(1, Ordering::Relaxed);
    format!("{}-{seq}", forge_core::now_ms().max(0))
}

fn scope_dir(root: &Path, scope: &str) -> Result<PathBuf, AttachError> {
    forge_paths::project::ProjectDirs::open(root)
        .map(|dirs| dirs.attachments(scope))
        .map_err(|err| AttachError::Unreadable {
            name: "the project folder".to_owned(),
            reason: err.to_string(),
        })
}

fn unreadable(name: &str, err: impl std::fmt::Display) -> AttachError {
    AttachError::Unreadable {
        name: name.to_owned(),
        reason: err.to_string(),
    }
}

pub fn store_pasted(dir: &Path, image: &ColorImage) -> Result<PathBuf, AttachError> {
    const NAME: &str = "The pasted image";
    let [width, height] = image.resolution();
    let mut rgba = Vec::with_capacity(image.pixels().len() * 4);
    for pixel in image.pixels() {
        rgba.extend_from_slice(&pixel.to_srgba_unmultiplied());
    }
    let buffer = image::RgbaImage::from_raw(width as u32, height as u32, rgba)
        .ok_or_else(|| unreadable(NAME, "its pixels do not match its size"))?;
    let mut png = Cursor::new(Vec::new());
    buffer
        .write_to(&mut png, image::ImageFormat::Png)
        .map_err(|err| unreadable(NAME, err))?;
    let png = png.into_inner();
    check_image_size(NAME, png.len() as u64)?;
    std::fs::create_dir_all(dir).map_err(|err| unreadable(NAME, err))?;
    let path = dir.join(format!("image-{}.png", next_stamp()));
    std::fs::write(&path, &png).map_err(|err| unreadable(NAME, err))?;
    Ok(path)
}

/// Check an image file and return the path to attach: the file itself when it is inside the
/// project, otherwise a copy stored in `dir`.
pub fn vet_file(root: &Path, dir: &Path, path: &Path) -> Result<PathBuf, AttachError> {
    let name = path
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_default();
    check_image(&name, 1)?;
    let absolute = if path.is_absolute() {
        path.to_path_buf()
    } else {
        root.join(path)
    };
    let len = std::fs::metadata(&absolute)
        .map_err(|err| unreadable(&name, err))?
        .len();
    check_image_size(&name, len)?;
    let inside = match (absolute.canonicalize(), root.canonicalize()) {
        (Ok(file), Ok(root)) => file.starts_with(root),
        _ => false,
    };
    if inside {
        return Ok(path.to_path_buf());
    }
    std::fs::create_dir_all(dir).map_err(|err| unreadable(&name, err))?;
    let stored = dir.join(format!("{}-{name}", next_stamp()));
    std::fs::copy(&absolute, &stored).map_err(|err| unreadable(&name, err))?;
    Ok(stored)
}

enum Done {
    Stored(Result<PathBuf, AttachError>),
    Vetted {
        from: PathBuf,
        result: Result<PathBuf, AttachError>,
    },
}

#[derive(Default)]
pub struct ImageState {
    inbox: Arc<Mutex<Vec<Done>>>,
    vetted: HashSet<PathBuf>,
    vetting: HashSet<PathBuf>,
    jobs: usize,
    pub notice: Option<String>,
    /// Test seam: use this folder instead of the open project's.
    pub root_override: Option<PathBuf>,
    /// The project this draft belongs to. Wins over the process-wide open-project root, so a
    /// draft brought back from a parked project stores and checks images in its own project.
    bound_root: Option<PathBuf>,
}

impl ImageState {
    pub fn bind_root(&mut self, root: Option<PathBuf>) {
        self.bound_root = root;
    }

    pub fn pending(&self) -> bool {
        self.jobs > 0 || !self.vetting.is_empty()
    }

    fn root(&self) -> Option<PathBuf> {
        self.root_override
            .clone()
            .or_else(|| self.bound_root.clone())
            .or_else(project_root)
    }

    fn spawn(&self, ctx: &Context, work: impl FnOnce() -> Done + Send + 'static) -> bool {
        let inbox = Arc::clone(&self.inbox);
        let ctx = ctx.clone();
        std::thread::Builder::new()
            .name("forge-attach".into())
            .spawn(move || {
                let done = work();
                inbox
                    .lock()
                    .unwrap_or_else(PoisonError::into_inner)
                    .push(done);
                ctx.request_repaint();
            })
            .is_ok()
    }

    fn fail(&mut self, error: AttachError) {
        self.notice = Some(error.to_string());
    }

    fn no_project(&mut self) {
        self.notice = Some("Open a project folder first, then attach the image again.".to_owned());
    }

    pub fn paste(
        &mut self,
        ctx: &Context,
        attached: usize,
        image: Arc<ColorImage>,
        session: SessionId,
    ) {
        self.notice = None;
        if let Err(error) = check_count(attached + self.jobs) {
            return self.fail(error);
        }
        let Some(root) = self.root() else {
            return self.no_project();
        };
        let scope = scope_name(session);
        self.jobs += 1;
        let started = self.spawn(ctx, move || {
            Done::Stored(scope_dir(&root, &scope).and_then(|dir| store_pasted(&dir, &image)))
        });
        if !started {
            self.jobs -= 1;
            self.fail(unreadable("The pasted image", "no thread to store it"));
        }
    }

    /// Attach dropped files: images join the list and are vetted next; anything else is refused.
    pub fn add_paths(&mut self, attachments: &mut Vec<PathBuf>, paths: Vec<PathBuf>) {
        self.notice = None;
        for path in paths {
            let name = path
                .file_name()
                .map(|n| n.to_string_lossy().into_owned())
                .unwrap_or_default();
            if !is_image_path(&path) {
                return self.fail(AttachError::Unsupported { name });
            }
            if let Err(error) = check_count(attachments.len()) {
                return self.fail(error);
            }
            if !attachments.contains(&path) {
                attachments.push(path);
            }
        }
    }

    /// Vet every attached image not yet seen: the picker and drops add raw paths.
    pub fn vet_new(&mut self, ctx: &Context, attachments: &mut Vec<PathBuf>, session: SessionId) {
        let fresh: Vec<PathBuf> = attachments
            .iter()
            .filter(|path| {
                is_image_path(path) && !self.vetted.contains(*path) && !self.vetting.contains(*path)
            })
            .cloned()
            .collect();
        if fresh.is_empty() {
            return;
        }
        let Some(root) = self.root() else {
            attachments.retain(|path| !fresh.contains(path));
            return self.no_project();
        };
        let scope = scope_name(session);
        for path in fresh {
            let (job_root, job_scope, job_path) = (root.clone(), scope.clone(), path.clone());
            let started = self.spawn(ctx, move || Done::Vetted {
                result: scope_dir(&job_root, &job_scope)
                    .and_then(|dir| vet_file(&job_root, &dir, &job_path)),
                from: job_path,
            });
            if started {
                self.vetting.insert(path);
            } else {
                attachments.retain(|kept| kept != &path);
                self.fail(unreadable("The image", "no thread to check it"));
            }
        }
    }

    pub fn drain(&mut self, attachments: &mut Vec<PathBuf>) {
        let done = std::mem::take(&mut *self.inbox.lock().unwrap_or_else(PoisonError::into_inner));
        for item in done {
            match item {
                Done::Stored(result) => {
                    self.jobs = self.jobs.saturating_sub(1);
                    match result {
                        Ok(path) => {
                            self.vetted.insert(path.clone());
                            attachments.push(path);
                        }
                        Err(error) => self.fail(error),
                    }
                }
                Done::Vetted { from, result } => {
                    self.vetting.remove(&from);
                    match result {
                        Ok(to) => {
                            self.vetted.insert(to.clone());
                            if let Some(slot) = attachments.iter_mut().find(|p| **p == from) {
                                *slot = to;
                            }
                        }
                        Err(error) => {
                            attachments.retain(|path| path != &from);
                            self.fail(error);
                        }
                    }
                }
            }
        }
    }

    /// Remove an attachment; a file Forge stored for it is deleted off the UI thread.
    pub fn remove(&mut self, attachments: &mut Vec<PathBuf>, path: &Path) {
        attachments.retain(|kept| kept != path);
        self.vetted.remove(path);
        self.notice = None;
        if let Some(root) = self.root()
            && path.starts_with(root.join(".forge").join("attachments"))
        {
            let doomed = path.to_path_buf();
            let _ = std::thread::Builder::new()
                .name("forge-attach-rm".into())
                .spawn(move || {
                    let _ = std::fs::remove_file(doomed);
                });
        }
    }
}

pub struct Incoming {
    pub pasted: Vec<Arc<ColorImage>>,
    pub dropped: Vec<PathBuf>,
}

pub fn incoming(ctx: &Context, paste_wanted: bool) -> Incoming {
    ctx.input(|input| Incoming {
        pasted: if paste_wanted {
            input
                .events
                .iter()
                .filter_map(|event| match event {
                    egui::Event::PasteImage(image) => Some(Arc::clone(image)),
                    _ => None,
                })
                .collect()
        } else {
            Vec::new()
        },
        dropped: input
            .raw
            .dropped_files
            .iter()
            .map(|file| file.path().to_path_buf())
            .collect(),
    })
}

pub fn files_hovering(ctx: &Context) -> bool {
    ctx.input(|input| !input.raw.hovered_files.is_empty())
}

const THUMB_PIXELS: u32 = 112;
const THUMB_CACHE_LIMIT: usize = 256;

pub enum Thumb {
    Loading,
    Ready(TextureHandle),
    Failed,
}

enum Entry {
    Loading,
    Ready(TextureHandle),
    Failed,
}

#[derive(Default)]
struct ThumbInner {
    entries: HashMap<PathBuf, Entry>,
    decoded: Vec<(PathBuf, Option<ColorImage>)>,
}

#[derive(Clone, Default)]
struct Thumbs(Arc<Mutex<ThumbInner>>);

fn decode_thumb(path: &Path) -> Option<ColorImage> {
    let len = std::fs::metadata(path).ok()?.len();
    if len == 0 || len > forge_core::attach::MAX_IMAGE_BYTES {
        return None;
    }
    let bytes = std::fs::read(path).ok()?;
    let decoded = image::load_from_memory(&bytes).ok()?;
    let small = decoded.thumbnail(THUMB_PIXELS, THUMB_PIXELS).to_rgba8();
    let size = [small.width() as usize, small.height() as usize];
    Some(ColorImage::from_rgba_unmultiplied(size, small.as_raw()))
}

/// The thumbnail for an image file. The first call starts the decode on a worker thread; the
/// texture is uploaded here, on the UI thread, once the pixels are ready.
pub fn thumb(ctx: &Context, path: &Path) -> Thumb {
    let thumbs: Thumbs = ctx.data_mut(|data| {
        data.get_temp_mut_or_insert_with(egui::Id::unique("forge.attach.thumbs"), Thumbs::default)
            .clone()
    });
    let mut inner = thumbs.0.lock().unwrap_or_else(PoisonError::into_inner);
    for (done, pixels) in std::mem::take(&mut inner.decoded) {
        let entry = match pixels {
            Some(pixels) => Entry::Ready(ctx.load_texture(
                format!("attach:{}", done.display()),
                pixels,
                TextureOptions::LINEAR,
            )),
            None => Entry::Failed,
        };
        inner.entries.insert(done, entry);
    }
    match inner.entries.get(path) {
        Some(Entry::Ready(texture)) => return Thumb::Ready(texture.clone()),
        Some(Entry::Failed) => return Thumb::Failed,
        Some(Entry::Loading) => return Thumb::Loading,
        None => {}
    }
    if inner.entries.len() >= THUMB_CACHE_LIMIT {
        inner
            .entries
            .retain(|_, entry| matches!(entry, Entry::Loading));
    }
    if !is_image_path(path) {
        inner.entries.insert(path.to_path_buf(), Entry::Failed);
        return Thumb::Failed;
    }
    inner.entries.insert(path.to_path_buf(), Entry::Loading);
    let shared = Arc::clone(&thumbs.0);
    let (ctx, file) = (ctx.clone(), path.to_path_buf());
    let started = std::thread::Builder::new()
        .name("forge-thumb".into())
        .spawn(move || {
            let pixels = decode_thumb(&file);
            shared
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .decoded
                .push((file, pixels));
            ctx.request_repaint();
        })
        .is_ok();
    if !started {
        inner.entries.insert(path.to_path_buf(), Entry::Failed);
        return Thumb::Failed;
    }
    Thumb::Loading
}

pub fn resolve(path: &Path) -> PathBuf {
    if path.is_absolute() {
        return path.to_path_buf();
    }
    match project_root() {
        Some(root) => root.join(path),
        None => path.to_path_buf(),
    }
}

/// Paint one thumbnail tile; with `removable`, a close button sits in its corner and the
/// returned flag is whether it was clicked.
pub fn thumb_tile(
    ui: &mut Ui,
    theme: &Theme,
    path: &Path,
    removable: Option<(usize, &str)>,
) -> bool {
    let c = theme.colors;
    let side = theme.sizes.attach_thumb;
    let file = resolve(path);
    let name = path
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_default();
    let (rect, tile) = ui.allocate_exact_size(vec2(side, side), Sense::hover());
    let radius = CornerRadius::same(theme.radii.r7);
    ui.painter().rect_filled(rect, radius, c.surface_2);
    match thumb(ui.ctx(), &file) {
        Thumb::Ready(texture) => {
            let size = texture.resolution_vec2();
            let scale = (side / size.x).min(side / size.y).min(1.0);
            let shown = Rect::from_center_size(rect.center(), size * scale);
            ui.painter().image(
                texture.id(),
                shown,
                Rect::from_min_max(Pos2::ZERO, Pos2::new(1.0, 1.0)),
                crate::theme::IMAGE_UNTINTED,
            );
        }
        Thumb::Loading | Thumb::Failed => {
            let extension = path
                .extension()
                .map(|e| e.to_string_lossy().to_uppercase())
                .unwrap_or_default();
            ui.painter().text(
                rect.center(),
                egui::Align2::CENTER_CENTER,
                extension,
                font_regular(theme.text.meta),
                c.text_muted,
            );
        }
    }
    ui.painter()
        .rect_stroke(rect, radius, Stroke::new(1.0, c.border), StrokeKind::Inside);
    tile.on_hover_text(name.as_str());
    let Some((index, label)) = removable else {
        return false;
    };
    let button = Rect::from_min_size(
        Pos2::new(rect.right() - theme.sizes.icon_small, rect.top()),
        vec2(theme.sizes.icon_small, theme.sizes.icon_small),
    );
    let response = ui.interact(
        button,
        ui.scope_id().with(("attach.remove", index)),
        Sense::click(),
    );
    let fill = if response.hovered() {
        c.hover_strong
    } else {
        c.surface
    };
    ui.painter()
        .rect_filled(button, CornerRadius::same(theme.radii.r7), fill);
    ui.painter().text(
        button.center(),
        egui::Align2::CENTER_CENTER,
        "×",
        font_regular(theme.text.dense),
        c.text_2,
    );
    AgentControl::button(format!("composer.attachment.remove:{index}"), label)
        .attach(ui, &response);
    response.clicked()
}

/// A wrapped row of read-only thumbnails, for a sent message.
pub fn thumb_row(ui: &mut Ui, theme: &Theme, paths: &[PathBuf]) {
    ui.horizontal_wrapped(|ui| {
        ui.spacing_mut().item_spacing = vec2(theme.space.s8, theme.space.s8);
        for path in paths {
            thumb_tile(ui, theme, path, None);
        }
    });
}

pub fn thumb_row_height(theme: &Theme, count: usize) -> f32 {
    if count == 0 {
        0.0
    } else {
        theme.sizes.attach_thumb + theme.space.s8
    }
}

/// The notice line under the chips: a refusal or the engine warning.
pub fn notice_line(ui: &mut Ui, theme: &Theme, text: &str, warning: bool) -> bool {
    let colour = if warning {
        theme.colors.warn
    } else {
        theme.colors.error
    };
    ui.add(
        egui::Label::new(
            RichText::new(text)
                .font(font_regular(theme.text.small))
                .color(colour),
        )
        .sense(Sense::click()),
    )
    .clicked()
}
