use std::collections::BTreeMap;
use std::path::PathBuf;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::{Duration, Instant};

use egui::epaint::text::{
    FallbackRequest, FontInsert, FontPriority, FontTweak, GlyphRasterizer, GlyphRasterizerRequest,
    InsertFontFamily, has_emoji_presentation,
};
use egui::{Context, FontData, FontDefinitions, FontFamily, FontId, RawInput};

use crate::theme::{FONT_MEDIUM, FONT_SEMIBOLD, Theme};

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Script {
    Han,
    Kana,
    Hangul,
    Emoji,
}

const EMOJI_ADVANCE_EM: f32 = 1.2;
const PROBE_SIZE: f32 = 100.0;

impl Script {
    pub fn of(c: char) -> Option<Self> {
        match c as u32 {
            0xA9
            | 0xAE
            | 0x203C
            | 0x2049
            | 0x20E3
            | 0x2122
            | 0x2139
            | 0x2194..=0x2199
            | 0x21A9..=0x21AA
            | 0x231A..=0x231B
            | 0x2328
            | 0x23CF
            | 0x23E9..=0x23F3
            | 0x23F8..=0x23FA
            | 0x24C2
            | 0x25AA..=0x25AB
            | 0x25B6
            | 0x25C0
            | 0x25FB..=0x25FE
            | 0x2600..=0x2604
            | 0x260E
            | 0x2611
            | 0x2614..=0x2615
            | 0x2618
            | 0x261D
            | 0x2620
            | 0x2622..=0x2623
            | 0x2626
            | 0x262A
            | 0x262E..=0x262F
            | 0x2638..=0x263A
            | 0x2640
            | 0x2642
            | 0x2648..=0x2653
            | 0x265F..=0x2660
            | 0x2663
            | 0x2665..=0x2666
            | 0x2668
            | 0x267B
            | 0x267E..=0x267F
            | 0x2692..=0x2697
            | 0x2699
            | 0x269B..=0x269C
            | 0x26A0..=0x26A1
            | 0x26A7
            | 0x26AA..=0x26AB
            | 0x26B0..=0x26B1
            | 0x26BD..=0x26BE
            | 0x26C4..=0x26C5
            | 0x26C8
            | 0x26CE..=0x26CF
            | 0x26D1
            | 0x26D3..=0x26D4
            | 0x26E9..=0x26EA
            | 0x26F0..=0x26F5
            | 0x26F7..=0x26FA
            | 0x26FD
            | 0x2702
            | 0x2705
            | 0x2708..=0x270D
            | 0x270F
            | 0x2712
            | 0x2714
            | 0x2716
            | 0x271D
            | 0x2721
            | 0x2728
            | 0x2733..=0x2734
            | 0x2744
            | 0x2747
            | 0x274C
            | 0x274E
            | 0x2753..=0x2755
            | 0x2757
            | 0x2763..=0x2764
            | 0x2795..=0x2797
            | 0x27A1
            | 0x27B0
            | 0x27BF
            | 0x2934..=0x2935
            | 0x2B05..=0x2B07
            | 0x2B1B..=0x2B1C
            | 0x2B50
            | 0x2B55
            | 0x3030
            | 0x303D
            | 0x3297
            | 0x3299
            | 0x1F000..=0x1FAFF => Some(Self::Emoji),
            0x3040..=0x30FF | 0x31F0..=0x31FF | 0xFF66..=0xFF9F => Some(Self::Kana),
            0x1100..=0x11FF | 0x3130..=0x318F | 0xA960..=0xA97F | 0xAC00..=0xD7FF => {
                Some(Self::Hangul)
            }
            0x2E80..=0x303F
            | 0x3190..=0x31EF
            | 0x3200..=0x33FF
            | 0x3400..=0x4DBF
            | 0x4E00..=0x9FFF
            | 0xF900..=0xFAFF
            | 0xFE30..=0xFE4F
            | 0xFF00..=0xFF65
            | 0xFFE0..=0xFFEE
            | 0x20000..=0x2FA1F => Some(Self::Han),
            _ => None,
        }
    }

    pub fn name(self) -> &'static str {
        match self {
            Self::Han => "SystemHan",
            Self::Kana => "SystemKana",
            Self::Hangul => "SystemHangul",
            Self::Emoji => EMOJI_FACE,
        }
    }
}

pub fn available(script: Script) -> bool {
    Theme::script_font_files(script)
        .iter()
        .any(|(file, _)| file.exists())
}

const EMOJI_FACE: &str = "SystemEmoji";

enum Slot {
    Loading(Vec<Context>),
    Ready(Face),
    Absent,
}

#[derive(Clone)]
pub struct Face {
    pub bytes: Arc<Vec<u8>>,
    pub index: u32,
    pub scale: f32,
}

static SLOTS: Mutex<BTreeMap<Script, Slot>> = Mutex::new(BTreeMap::new());
static APPLYING: AtomicUsize = AtomicUsize::new(0);

#[derive(Clone, Copy)]
struct EmojiApplied;

fn emoji_applied_id() -> egui::Id {
    egui::Id::unique("forge-lazy-fonts-emoji-applied")
}

pub fn applied_faces(ctx: &Context) -> Vec<(Script, Face)> {
    let applied = ctx
        .data(|data| data.get_temp::<EmojiApplied>(emoji_applied_id()))
        .is_some();
    ready_faces()
        .into_iter()
        .filter(|(script, _)| *script == Script::Emoji && applied)
        .collect()
}

pub fn ready_faces() -> Vec<(Script, Face)> {
    slots()
        .iter()
        .filter_map(|(script, slot)| match slot {
            Slot::Ready(face) => Some((*script, face.clone())),
            _ => None,
        })
        .collect()
}

fn slots() -> MutexGuard<'static, BTreeMap<Script, Slot>> {
    SLOTS
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
}

fn insert_for(script: Script, face: &Face) -> FontInsert {
    let families = [
        FontFamily::Proportional,
        FontFamily::Monospace,
        FontFamily::Name(FONT_MEDIUM.into()),
        FontFamily::Name(FONT_SEMIBOLD.into()),
    ]
    .into_iter()
    .map(|family| InsertFontFamily {
        family,
        priority: FontPriority::Lowest,
    })
    .collect();
    FontInsert::new(script.name(), face_data(face), families)
}

pub fn face_data(face: &Face) -> FontData {
    FontData::from_blob(Arc::clone(&face.bytes) as _, face.index).tweak(FontTweak {
        scale: face.scale,
        ..FontTweak::default()
    })
}

fn read_first(files: &[(PathBuf, u32)]) -> Option<(Arc<Vec<u8>>, u32)> {
    files.iter().find_map(|(file, index)| {
        std::fs::read(file)
            .ok()
            .map(|bytes| (Arc::new(bytes), *index))
    })
}

fn emoji_scale(bytes: &Arc<Vec<u8>>, index: u32) -> f32 {
    let probe = Context::default();
    let mut fonts = FontDefinitions::empty();
    fonts.font_data.insert(
        "probe".to_owned(),
        Arc::new(FontData::from_blob(Arc::clone(bytes) as _, index)),
    );
    for family in [FontFamily::Proportional, FontFamily::Monospace] {
        fonts.families.insert(family, vec!["probe".to_owned()]);
    }
    probe.set_fonts(fonts);
    probe
        .run_ui(RawInput::default(), |_| {})
        .textures_delta
        .clear();
    let width =
        probe.fonts_mut(|fonts| fonts.glyph_width(&FontId::proportional(PROBE_SIZE), '\u{1F600}'));
    if width > 1.0 {
        EMOJI_ADVANCE_EM * PROBE_SIZE / width
    } else {
        1.0
    }
}

fn apply(ctx: &Context, script: Script, face: &Face) {
    if script == Script::Emoji {
        ctx.set_fonts(Theme::font_definitions(&ready_faces()));
        ctx.data_mut(|data| data.insert_temp(emoji_applied_id(), EmojiApplied));
    } else {
        ctx.add_font(insert_for(script, face));
    }
    ctx.request_repaint();
}

struct Busy;

impl Busy {
    fn begin() -> Self {
        APPLYING.fetch_add(1, Ordering::SeqCst);
        Busy
    }
}

impl Drop for Busy {
    fn drop(&mut self) {
        APPLYING.fetch_sub(1, Ordering::SeqCst);
    }
}

fn start_load(script: Script, files: Vec<(PathBuf, u32)>) {
    let busy = Busy::begin();
    let spawned = std::thread::Builder::new()
        .name(format!("forge-font-{}", script.name()))
        .spawn(move || {
            let _busy = busy;
            let face = read_first(&files).map(|(bytes, index)| {
                let scale = if script == Script::Emoji {
                    emoji_scale(&bytes, index)
                } else {
                    1.0
                };
                Face {
                    bytes,
                    index,
                    scale,
                }
            });
            let waiting = {
                let mut slots = slots();
                let waiting = match slots.remove(&script) {
                    Some(Slot::Loading(waiting)) => waiting,
                    _ => Vec::new(),
                };
                slots.insert(
                    script,
                    match &face {
                        Some(face) => Slot::Ready(face.clone()),
                        None => Slot::Absent,
                    },
                );
                waiting
            };
            if let Some(face) = face {
                for ctx in waiting {
                    apply(&ctx, script, &face);
                }
            }
        });
    if spawned.is_err() {
        slots().insert(script, Slot::Absent);
    }
}

fn start_apply(ctx: &Context, script: Script, face: Face) {
    let busy = Busy::begin();
    let ctx = ctx.clone();
    let spawned = std::thread::Builder::new()
        .name("forge-font-apply".to_owned())
        .spawn(move || {
            let _busy = busy;
            apply(&ctx, script, &face);
        });
    drop(spawned);
}

fn emoji_pending(ctx: &Context) -> bool {
    ctx.data_mut(|data| {
        let id = emoji_applied_id();
        if data.get_temp::<EmojiApplied>(id).is_some() {
            return false;
        }
        data.insert_temp(id, EmojiApplied);
        true
    })
}

#[derive(Default)]
struct Wanted(Mutex<Vec<Script>>);

impl Wanted {
    fn add(&self, script: Script) {
        let mut list = self.0.lock().unwrap_or_else(|p| p.into_inner());
        if !list.contains(&script) {
            list.push(script);
        }
    }

    fn take(&self) -> Vec<Script> {
        std::mem::take(&mut *self.0.lock().unwrap_or_else(|p| p.into_inner()))
    }
}

fn ready(script: Script) -> Option<Face> {
    match slots().get(&script) {
        Some(Slot::Ready(face)) => Some(face.clone()),
        _ => None,
    }
}

fn request(ctx: &Context, script: Script) -> Option<Face> {
    let mut slots = slots();
    match slots.get_mut(&script) {
        Some(Slot::Ready(face)) => Some(face.clone()),
        Some(Slot::Loading(waiting)) => {
            if !waiting.contains(ctx) {
                waiting.push(ctx.clone());
            }
            None
        }
        Some(Slot::Absent) => None,
        None => {
            let files = Theme::script_font_files(script);
            if files.iter().all(|(file, _)| !file.exists()) {
                slots.insert(script, Slot::Absent);
                return None;
            }
            slots.insert(script, Slot::Loading(vec![ctx.clone()]));
            drop(slots);
            start_load(script, files);
            None
        }
    }
}

fn font_for(wanted: &Wanted, request_: &FallbackRequest<'_>) -> Option<FontInsert> {
    let script = Script::of(request_.cluster.chars().next()?)?;
    if script == Script::Emoji {
        wanted.add(script);
        return None;
    }
    match ready(script) {
        Some(face) => Some(insert_for(script, &face)),
        None => {
            wanted.add(script);
            None
        }
    }
}

fn resolve(ctx: &Context, script: Script) {
    let Some(face) = request(ctx, script) else {
        return;
    };
    if script == Script::Emoji {
        settle_emoji(ctx, face);
    } else {
        start_apply(ctx, script, face);
    }
}

fn settle_emoji(ctx: &Context, face: Face) {
    if emoji_pending(ctx) {
        start_apply(ctx, Script::Emoji, face);
    }
}

pub fn install(ctx: &Context) {
    let wanted = Arc::new(Wanted::default());
    let provider = Arc::clone(&wanted);
    ctx.set_font_providers(vec![Arc::new(move |request_: &FallbackRequest<'_>| {
        font_for(&provider, request_)
    })]);
    let rasterizer = Arc::clone(&wanted);
    ctx.add_glyph_rasterizer(
        GlyphRasterizer::new(
            "forge_ui::lazy_fonts::emoji",
            move |request_: &GlyphRasterizerRequest<'_>| {
                if has_emoji_presentation(request_.cluster) {
                    rasterizer.add(Script::Emoji);
                }
                None
            },
        )
        .with_priority(FontPriority::Highest),
    );
    ctx.on_end_pass(
        "forge_ui::lazy_fonts",
        Arc::new(move |ui: &mut egui::Ui| {
            for script in wanted.take() {
                resolve(ui.ctx(), script);
            }
        }),
    );
}

pub fn busy() -> bool {
    APPLYING.load(Ordering::SeqCst) > 0
        || slots()
            .values()
            .any(|slot| matches!(slot, Slot::Loading(_)))
}

pub fn wait_idle(timeout: Duration) -> bool {
    let deadline = Instant::now() + timeout;
    loop {
        if !busy() {
            return true;
        }
        if Instant::now() >= deadline {
            return false;
        }
        std::thread::sleep(Duration::from_millis(10));
    }
}

pub fn loaded_scripts() -> Vec<Script> {
    slots()
        .iter()
        .filter(|(_, slot)| matches!(slot, Slot::Ready(..)))
        .map(|(script, _)| *script)
        .collect()
}
