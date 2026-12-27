//! The agent browser and the browser pane on Linux: the window keeps each page's place and
//! speaks the browser protocol for it (the same bridge as on a Mac, D419), the helper draws it.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::sync::atomic::{AtomicU32, Ordering};
use std::time::Duration;

use base64::Engine as _;
use forge_browser::BoxFuture;
use forge_browser::bridge::{
    Area, Bridge, History, PageEvent, PageEvents, PageInfo, PageResult, Pages, ShotFormat, World,
};
use forge_core::browser::TabOwner;
use serde_json::Value;

use super::client::{self, locked};
use super::wire::{Ask, Call, Kind, Open, Place};
use crate::webviews::{NativeView, PagePlace, PhysicalBounds, ViewRequest, page_place};

const LOAD_WAIT: Duration = Duration::from_secs(20);

#[derive(Clone)]
struct Page {
    profile: PathBuf,
    url: String,
    title: String,
    parked: bool,
    pane: Option<(f64, f64, f64, f64)>,
    last_size: Option<(f64, f64)>,
    device: Option<(u32, u32)>,
    place: Place,
}

static PAGES: Mutex<BTreeMap<String, Page>> = Mutex::new(BTreeMap::new());
static EVENTS: std::sync::OnceLock<PageEvents> = std::sync::OnceLock::new();
/// Pixels per point of the window, as `f32` bits.
static SCALE: AtomicU32 = AtomicU32::new(0x3f80_0000);

fn events() -> &'static PageEvents {
    EVENTS.get_or_init(PageEvents::default)
}

fn scale() -> f64 {
    f64::from(f32::from_bits(SCALE.load(Ordering::Relaxed))).max(0.5)
}

pub fn set_scale(pixels_per_point: f32) {
    SCALE.store(pixels_per_point.to_bits(), Ordering::Relaxed);
}

/// Where the helper should put a page: `page_place` works in points, the helper in pixels.
#[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
fn placed(
    pane: Option<(f64, f64, f64, f64)>,
    last_size: Option<(f64, f64)>,
    device: Option<(u32, u32)>,
    parked: bool,
    scale: f64,
) -> Place {
    let PagePlace {
        x,
        y,
        width,
        height,
        zoom,
    } = page_place(pane, last_size, device);
    Place {
        x: (x * scale).round() as i32,
        y: (y * scale).round() as i32,
        width: (width * scale).round() as u32,
        height: (height * scale).round() as u32,
        zoom: zoom * scale,
        shown: pane.is_some() || parked,
    }
}

impl Page {
    fn replace(&mut self) -> Place {
        self.place = placed(self.pane, self.last_size, self.device, self.parked, scale());
        if let Some((_, _, width, height)) = self.pane {
            self.last_size = Some((width, height));
        }
        self.place
    }
}

fn move_page(id: &str, change: impl FnOnce(&mut Page)) {
    let place = locked(&PAGES).get_mut(id).map(|page| {
        change(page);
        page.replace()
    });
    if let (Some(place), Some(link)) = (place, client::link()) {
        let _ = link.send(&Ask::Place {
            view: id.to_owned(),
            place,
        });
    }
}

pub fn happened(id: &str, profile: &Path, event: PageEvent) {
    if let PageEvent::Info { url, title } = &event
        && let Some(page) = locked(&PAGES).get_mut(id)
    {
        page.url.clone_from(url);
        page.title.clone_from(title);
    }
    events().send(profile, id, event);
}

pub fn failed(id: &str, error: String) {
    let profile = locked(&PAGES).get(id).map(|page| page.profile.clone());
    if let Some(profile) = profile {
        events().send(&profile, id, PageEvent::Failed { error });
    }
}

pub fn all_lost() {
    let lost: Vec<_> = locked(&PAGES)
        .iter()
        .map(|(id, page)| (id.clone(), page.profile.clone()))
        .collect();
    for (id, profile) in lost {
        events().send(&profile, &id, PageEvent::Crashed);
    }
}

pub struct PageView {
    id: String,
    pane: PhysicalBounds,
}

fn points(bounds: PhysicalBounds) -> (f64, f64, f64, f64) {
    let scale = scale();
    (
        f64::from(bounds.x) / scale,
        f64::from(bounds.y) / scale,
        f64::from(bounds.width) / scale,
        f64::from(bounds.height) / scale,
    )
}

impl NativeView for PageView {
    fn set_bounds(&mut self, bounds: PhysicalBounds) -> Result<(), String> {
        self.pane = bounds;
        move_page(&self.id, |page| page.pane = Some(points(bounds)));
        Ok(())
    }

    fn set_visible(&mut self, visible: bool) -> Result<(), String> {
        let pane = self.pane;
        move_page(&self.id, |page| {
            page.pane = visible.then(|| points(pane));
        });
        Ok(())
    }

    fn focus_parent(&self) {
        if let Some(link) = client::link() {
            let _ = link.send(&Ask::FocusParent {
                view: self.id.clone(),
            });
        }
    }
}

impl Drop for PageView {
    fn drop(&mut self) {
        if let Some(link) = client::link() {
            let _ = link.send(&Ask::Close {
                view: self.id.clone(),
            });
        }
        if let Some(page) = locked(&PAGES).remove(&self.id) {
            events().send(&page.profile, &self.id, PageEvent::Closed);
        }
    }
}

#[derive(Default)]
pub struct Host {
    bridge: Option<Bridge>,
}

impl Host {
    pub fn create(
        &mut self,
        window: &eframe::Frame,
        request: ViewRequest<'_>,
    ) -> Result<PageView, String> {
        let profile = client::checked_profile(request.profile)?;
        let parent = client::parent_window(window)?;
        let link = client::start()?;
        std::fs::create_dir_all(&profile)
            .map_err(|err| format!("create {}: {err}", profile.display()))?;
        if self.bridge.is_none() {
            self.bridge = Some(Bridge::start(
                std::sync::Arc::new(LinuxPages),
                events().clone(),
            )?);
        }
        if let Some(bridge) = &self.bridge {
            bridge.offer(&profile)?;
        }
        let id = format!("page-{}", request.tab.0);
        let agent = matches!(request.owner, TabOwner::Agent { .. });
        let mut page = Page {
            profile: profile.clone(),
            url: request.url.to_owned(),
            title: String::new(),
            parked: agent,
            pane: None,
            last_size: None,
            device: None,
            place: Place::default(),
        };
        let place = page.replace();
        locked(&PAGES).insert(id.clone(), page);
        link.send(&Ask::Open(Open {
            view: id.clone(),
            parent,
            kind: Kind::Page,
            profile,
            url: request.url.to_owned(),
            private: agent,
            place,
        }))?;
        tracing::info!(
            target: "forge::webview",
            tab = request.tab.0,
            owner = ?request.owner,
            "web view created as a child of the Forge window"
        );
        Ok(PageView {
            id,
            pane: request.bounds,
        })
    }
}

async fn ask(id: String, call: Call) -> Result<Value, String> {
    let link = client::link().ok_or("the browser page is closed")?;
    link.call(&id, call)
        .await
        .unwrap_or_else(|_| Err("the browser page closed before it answered".into()))
}

struct Shot {
    /// Pixels per page point.
    zoom: f64,
    width: u32,
    height: u32,
}

/// Cuts the wanted part out of a picture of the visible page and gives it one pixel per page
/// point, which is what the bridge and the agents count in.
#[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
fn finish_shot(
    png: &[u8],
    shot: &Shot,
    area: Option<Area>,
    format: ShotFormat,
) -> Result<Vec<u8>, String> {
    let bad = |err: image::ImageError| format!("save the screenshot: {err}");
    let picture = image::load_from_memory_with_format(png, image::ImageFormat::Png).map_err(bad)?;
    let zoom = shot.zoom.max(0.1);
    let area = area.unwrap_or(Area {
        x: 0.0,
        y: 0.0,
        width: f64::from(shot.width) / zoom,
        height: f64::from(shot.height) / zoom,
    });
    let pixel = |value: f64| (value * zoom).round().max(0.0) as u32;
    let cut = picture.crop_imm(
        pixel(area.x),
        pixel(area.y),
        pixel(area.width).max(1),
        pixel(area.height).max(1),
    );
    let sized = cut.resize_exact(
        (f64::from(cut.width()) / zoom).round().max(1.0) as u32,
        (f64::from(cut.height()) / zoom).round().max(1.0) as u32,
        image::imageops::FilterType::Triangle,
    );
    let sized = sized.to_rgb8();
    let mut out = std::io::Cursor::new(Vec::new());
    match format {
        ShotFormat::Png => sized.write_to(&mut out, image::ImageFormat::Png),
        ShotFormat::Jpeg { quality } => sized.write_with_encoder(
            image::codecs::jpeg::JpegEncoder::new_with_quality(&mut out, quality),
        ),
    }
    .map_err(bad)?;
    Ok(out.into_inner())
}

pub struct LinuxPages;

impl Pages for LinuxPages {
    fn list(&self, profile: &Path) -> BoxFuture<'_, Vec<PageInfo>> {
        let pages = locked(&PAGES)
            .iter()
            .filter(|(_, page)| page.profile == profile)
            .map(|(id, page)| PageInfo {
                id: id.clone(),
                url: page.url.clone(),
                title: page.title.clone(),
            })
            .collect::<Vec<_>>();
        Box::pin(async move { pages })
    }

    fn navigate(&self, page: &str, url: &str) -> PageResult<'_, ()> {
        let opened = ask(
            page.to_owned(),
            Call::Load {
                url: url.to_owned(),
            },
        );
        Box::pin(async move {
            tokio::time::timeout(LOAD_WAIT, opened)
                .await
                .unwrap_or_else(|_| {
                    Err("the page has not answered after 20 s; it may still be loading, so wait for its text or open it again".into())
                })
                .map(|_| ())
        })
    }

    fn reload(&self, page: &str) -> PageResult<'_, ()> {
        let done = ask(page.to_owned(), Call::Reload);
        Box::pin(async move { done.await.map(|_| ()) })
    }

    fn history(&self, page: &str) -> PageResult<'_, History> {
        let done = ask(page.to_owned(), Call::History);
        Box::pin(async move {
            serde_json::from_value(done.await?).map_err(|err| format!("page history: {err}"))
        })
    }

    fn go(&self, page: &str, entry: usize) -> PageResult<'_, ()> {
        let done = ask(page.to_owned(), Call::Go { entry });
        Box::pin(async move { done.await.map(|_| ()) })
    }

    fn evaluate(&self, page: &str, world: World, script: &str) -> PageResult<'_, Value> {
        Box::pin(ask(
            page.to_owned(),
            Call::Eval {
                world,
                script: script.to_owned(),
            },
        ))
    }

    fn screenshot(
        &self,
        page: &str,
        area: Option<Area>,
        format: ShotFormat,
    ) -> PageResult<'_, Vec<u8>> {
        let id = page.to_owned();
        let shot = locked(&PAGES).get(page).map(|page| Shot {
            zoom: page.place.zoom,
            width: page.place.width,
            height: page.place.height,
        });
        Box::pin(async move {
            let shot = shot.ok_or("the browser page is closed")?;
            let answer = ask(id, Call::Shot).await?;
            let png = base64::engine::general_purpose::STANDARD
                .decode(answer.as_str().unwrap_or_default())
                .map_err(|err| format!("read the screenshot: {err}"))?;
            tokio::task::spawn_blocking(move || finish_shot(&png, &shot, area, format))
                .await
                .map_err(|err| format!("save the screenshot: {err}"))?
        })
    }

    fn set_device(
        &self,
        page: &str,
        size: Option<(u32, u32)>,
        user_agent: Option<&str>,
    ) -> PageResult<'_, ()> {
        if let Some(link) = client::link() {
            let _ = link.send(&Ask::UserAgent {
                view: page.to_owned(),
                agent: user_agent.map(str::to_owned),
            });
        }
        move_page(page, |page| page.device = size);
        Box::pin(async { Ok(()) })
    }
}
