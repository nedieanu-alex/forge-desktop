use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use base64::Engine;
use serde_json::{Value, json};
use tokio::sync::{broadcast, mpsc};

use crate::BoxFuture;
use crate::capture::CAPTURE_WORLD;

mod server;

pub use server::Bridge;

pub const PAGE_SCRIPT: &str = include_str!("../assets/page.js");
pub const LOG_SCRIPT: &str = include_str!("../assets/page_log.js");
pub const LOG_HANDLER: &str = "forgePageLog";
pub const LOG_RECORD_MAX: usize = 64 * 1024;

const PHONE_USER_AGENT: &str = "Mozilla/5.0 (iPhone; CPU iPhone OS 18_0 like Mac OS X) AppleWebKit/605.1.15 (KHTML, like Gecko) Version/18.0 Mobile/15E148 Safari/604.1";
const MAIN_FRAME: &str = "main";
const FORGE_CONTEXT: i64 = 2;
const SHOT_MAX_EDGE: f64 = 16_384.0;
const ANSWER_WAIT: Duration = Duration::from_secs(30);
const WHOLE_PAGE_WAIT: Duration = Duration::from_secs(20);
const STRIP_SETTLE: Duration = Duration::from_millis(60);
const CAST_EVERY: Duration = Duration::from_millis(500);
const EVENTS_CAP: usize = 1_024;
const RECORDS_PER_SECOND: u32 = 300;

pub type PageResult<'a, T> = BoxFuture<'a, Result<T, String>>;

#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct PageInfo {
    pub id: String,
    pub url: String,
    pub title: String,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub enum World {
    Page,
    Forge,
}

#[derive(Clone, Copy, Debug, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct Area {
    pub x: f64,
    pub y: f64,
    pub width: f64,
    pub height: f64,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub enum ShotFormat {
    Png,
    Jpeg { quality: u8 },
}

#[derive(Clone, Debug, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct History {
    pub current: usize,
    pub entries: Vec<(String, String)>,
}

pub trait Pages: Send + Sync + 'static {
    fn list(&self, profile: &Path) -> BoxFuture<'_, Vec<PageInfo>>;
    fn navigate(&self, page: &str, url: &str) -> PageResult<'_, ()>;
    fn reload(&self, page: &str) -> PageResult<'_, ()>;
    fn history(&self, page: &str) -> PageResult<'_, History>;
    fn go(&self, page: &str, entry: usize) -> PageResult<'_, ()>;
    fn evaluate(&self, page: &str, world: World, script: &str) -> PageResult<'_, Value>;
    fn screenshot(
        &self,
        page: &str,
        area: Option<Area>,
        format: ShotFormat,
    ) -> PageResult<'_, Vec<u8>>;
    fn set_device(
        &self,
        page: &str,
        size: Option<(u32, u32)>,
        user_agent: Option<&str>,
    ) -> PageResult<'_, ()>;
}

#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub enum PageEvent {
    Started { url: String },
    Status { url: String, status: u16 },
    Committed { url: String },
    Loaded,
    Failed { error: String },
    Info { url: String, title: String },
    Popup { url: String },
    Dialog { message: String },
    FileChooser,
    Crashed,
    Log { record: String },
    Closed,
}

#[derive(Clone, Debug)]
struct Sent {
    profile: PathBuf,
    page: String,
    event: PageEvent,
}

#[derive(Clone, Debug)]
pub struct PageEvents {
    tx: broadcast::Sender<Sent>,
}

impl Default for PageEvents {
    fn default() -> Self {
        PageEvents {
            tx: broadcast::channel(EVENTS_CAP).0,
        }
    }
}

impl PageEvents {
    pub fn send(&self, profile: &Path, page: &str, event: PageEvent) {
        let _ = self.tx.send(Sent {
            profile: profile.to_path_buf(),
            page: page.to_owned(),
            event,
        });
    }
}

fn session_id(page: &str) -> String {
    format!("session-{page}")
}

type Casts = Arc<Mutex<HashMap<String, tokio::task::JoinHandle<()>>>>;

#[derive(Clone)]
struct Peer {
    pages: Arc<dyn Pages>,
    profile: PathBuf,
    attached: Arc<Mutex<HashSet<String>>>,
    casts: Casts,
    out: mpsc::Sender<String>,
}

fn locked<T>(mutex: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(|err| err.into_inner())
}

impl Drop for Peer {
    fn drop(&mut self) {
        if Arc::strong_count(&self.casts) == 1 {
            for (_, cast) in locked(&self.casts).drain() {
                cast.abort();
            }
        }
    }
}

fn message(session: Option<&str>, method: &str, params: Value) -> String {
    let mut event = json!({ "method": method, "params": params });
    if let Some(session) = session {
        event["sessionId"] = json!(session);
    }
    event.to_string()
}

fn target_info(page: &PageInfo) -> Value {
    json!({
        "targetId": page.id,
        "type": "page",
        "title": page.title,
        "url": page.url,
        "attached": false,
    })
}

fn text<'a>(params: &'a Value, key: &str) -> Result<&'a str, String> {
    params
        .get(key)
        .and_then(Value::as_str)
        .ok_or_else(|| format!("{key} is missing"))
}

fn number(params: &Value, key: &str) -> f64 {
    params.get(key).and_then(Value::as_f64).unwrap_or(0.0)
}

fn shot_format(params: &Value) -> ShotFormat {
    match params.get("format").and_then(Value::as_str) {
        Some("jpeg") => ShotFormat::Jpeg {
            quality: params
                .get("quality")
                .and_then(Value::as_u64)
                .and_then(|quality| u8::try_from(quality.min(100)).ok())
                .unwrap_or(80),
        },
        _ => ShotFormat::Png,
    }
}

fn area(value: &Value) -> Option<Area> {
    let area = Area {
        x: number(value, "x"),
        y: number(value, "y"),
        width: number(value, "width").min(SHOT_MAX_EDGE),
        height: number(value, "height").min(SHOT_MAX_EDGE),
    };
    (area.width >= 1.0 && area.height >= 1.0).then_some(area)
}

pub fn url_allowed(url: &str) -> bool {
    url.starts_with("https://") || url.starts_with("http://") || url.starts_with("about:blank")
}

impl Peer {
    async fn answer(&self, raw: &str) -> Option<String> {
        let call: Value = serde_json::from_str(raw).ok()?;
        let id = call.get("id")?.as_u64()?;
        let method = call.get("method").and_then(Value::as_str).unwrap_or("");
        let session = call.get("sessionId").and_then(Value::as_str);
        let params = call.get("params").cloned().unwrap_or(Value::Null);
        let done = tokio::time::timeout(ANSWER_WAIT, self.run(session, method, &params))
            .await
            .unwrap_or_else(|_| {
                Err(format!(
                    "the page did not answer {method} in {} s",
                    ANSWER_WAIT.as_secs()
                ))
            });
        let mut reply = match done {
            Ok(result) => json!({ "id": id, "result": result }),
            Err(error) => json!({ "id": id, "error": { "code": -32000, "message": error } }),
        };
        if let Some(session) = session {
            reply["sessionId"] = json!(session);
        }
        Some(reply.to_string())
    }

    async fn run(
        &self,
        session: Option<&str>,
        method: &str,
        params: &Value,
    ) -> Result<Value, String> {
        let Some(session) = session else {
            return self.browser(method, params).await;
        };
        let page = session
            .strip_prefix("session-")
            .filter(|page| locked(&self.attached).contains(*page))
            .ok_or("this page is not attached")?;
        self.page(page, method, params).await
    }

    async fn browser(&self, method: &str, params: &Value) -> Result<Value, String> {
        match method {
            "Browser.setDownloadBehavior" | "Target.setDiscoverTargets" | "Target.closeTarget" => {
                Ok(json!({}))
            }
            "Target.getTargets" => {
                let pages = self.pages.list(&self.profile).await;
                Ok(json!({ "targetInfos": pages.iter().map(target_info).collect::<Vec<_>>() }))
            }
            "Target.attachToTarget" => {
                let wanted = text(params, "targetId")?;
                if !self
                    .pages
                    .list(&self.profile)
                    .await
                    .iter()
                    .any(|page| page.id == wanted)
                {
                    return Err("no page with that id in this browser".into());
                }
                locked(&self.attached).insert(wanted.to_owned());
                Ok(json!({ "sessionId": session_id(wanted) }))
            }
            _ => Err(unsupported(method)),
        }
    }

    async fn page(&self, page: &str, method: &str, params: &Value) -> Result<Value, String> {
        match method {
            "Page.enable"
            | "Runtime.enable"
            | "Network.enable"
            | "DOM.enable"
            | "Accessibility.enable"
            | "Page.setInterceptFileChooserDialog"
            | "Page.handleJavaScriptDialog"
            | "Page.screencastFrameAck"
            | "Emulation.setTouchEmulationEnabled" => Ok(json!({})),
            "Page.navigate" => {
                let url = text(params, "url")?;
                if !url_allowed(url) {
                    return Err("only http and https addresses can be opened".into());
                }
                let url = url::Url::parse(url).map_err(|err| format!("the address: {err}"))?;
                self.pages.navigate(page, url.as_str()).await?;
                Ok(json!({ "frameId": MAIN_FRAME }))
            }
            "Page.reload" => self.pages.reload(page).await.map(|()| json!({})),
            "Page.getNavigationHistory" => {
                let history = self.pages.history(page).await?;
                let entries = history
                    .entries
                    .iter()
                    .enumerate()
                    .map(|(id, (url, title))| json!({ "id": id, "url": url, "title": title }))
                    .collect::<Vec<_>>();
                Ok(json!({ "currentIndex": history.current, "entries": entries }))
            }
            "Page.navigateToHistoryEntry" => {
                let entry = params
                    .get("entryId")
                    .and_then(Value::as_u64)
                    .and_then(|entry| usize::try_from(entry).ok())
                    .ok_or("entryId is missing")?;
                self.pages.go(page, entry).await.map(|()| json!({}))
            }
            "Page.getFrameTree" => Ok(json!({ "frameTree": { "frame": { "id": MAIN_FRAME } } })),
            "Page.createIsolatedWorld" => match text(params, "worldName")? {
                CAPTURE_WORLD => Ok(json!({ "executionContextId": FORGE_CONTEXT })),
                other => Err(format!("no isolated world is named {other}")),
            },
            "Runtime.evaluate" => {
                let world = match params.get("contextId").and_then(Value::as_i64) {
                    Some(FORGE_CONTEXT) => World::Forge,
                    Some(other) => return Err(format!("no script context {other}")),
                    None => World::Page,
                };
                let script = text(params, "expression")?;
                Ok(match self.pages.evaluate(page, world, script).await {
                    Ok(value) => json!({ "result": { "value": value } }),
                    Err(error) => {
                        json!({ "result": {}, "exceptionDetails": { "text": error } })
                    }
                })
            }
            "Accessibility.getFullAXTree" => self.ask(page, "ax", None).await,
            "DOM.scrollIntoViewIfNeeded" => {
                self.ask(page, "scroll", Some(node(params)?)).await?;
                Ok(json!({}))
            }
            "DOM.getContentQuads" => self.ask(page, "quads", Some(node(params)?)).await,
            "Input.dispatchMouseEvent" => {
                let event = json!({
                    "kind": text(params, "type")?,
                    "x": number(params, "x"),
                    "y": number(params, "y"),
                    "button": params.get("button").and_then(Value::as_str).unwrap_or("none"),
                    "clicks": params.get("clickCount").and_then(Value::as_u64).unwrap_or(0),
                    "deltaX": number(params, "deltaX"),
                    "deltaY": number(params, "deltaY"),
                    "modifiers": params.get("modifiers").and_then(Value::as_u64).unwrap_or(0),
                    "touch": params.get("emulateTouchFromMouseEvent").and_then(Value::as_bool).unwrap_or(false),
                });
                self.ask(page, "mouse", Some(event)).await?;
                Ok(json!({}))
            }
            "Input.dispatchKeyEvent" => {
                let event = json!({
                    "kind": text(params, "type")?,
                    "key": text(params, "key")?,
                    "code": params.get("code").and_then(Value::as_str).unwrap_or(""),
                    "text": params.get("text").and_then(Value::as_str).unwrap_or(""),
                    "modifiers": params.get("modifiers").and_then(Value::as_u64).unwrap_or(0),
                });
                self.ask(page, "key", Some(event)).await?;
                Ok(json!({}))
            }
            "Input.insertText" => {
                self.ask(page, "text", Some(json!(text(params, "text")?)))
                    .await?;
                Ok(json!({}))
            }
            "Emulation.clearDeviceMetricsOverride" => {
                self.pages.set_device(page, None, None).await?;
                Ok(json!({}))
            }
            "Emulation.setDeviceMetricsOverride" => {
                let edge = |key: &str| {
                    params
                        .get(key)
                        .and_then(Value::as_u64)
                        .and_then(|edge| u32::try_from(edge).ok())
                        .filter(|edge| (100..=8_192).contains(edge))
                        .ok_or_else(|| format!("{key} is out of range"))
                };
                let size = (edge("width")?, edge("height")?);
                let phone =
                    params.get("mobile").and_then(Value::as_bool) == Some(true) && size.0 < 600;
                self.pages
                    .set_device(page, Some(size), phone.then_some(PHONE_USER_AGENT))
                    .await?;
                Ok(json!({}))
            }
            "Emulation.setUserAgentOverride" => Ok(json!({})),
            "Page.captureScreenshot" => {
                let whole =
                    params.get("captureBeyondViewport").and_then(Value::as_bool) == Some(true);
                let format = shot_format(params);
                let shot = match params.get("clip") {
                    None if whole => self.whole_page(page, format).await?,
                    clip => {
                        let clip = clip.and_then(area);
                        self.pages.screenshot(page, clip, format).await?
                    }
                };
                Ok(json!({ "data": base64::engine::general_purpose::STANDARD.encode(shot) }))
            }
            "Page.startScreencast" => {
                self.start_cast(page, shot_format(params));
                Ok(json!({}))
            }
            "Page.stopScreencast" => {
                if let Some(cast) = locked(&self.casts).remove(page) {
                    cast.abort();
                }
                Ok(json!({}))
            }
            _ => Err(unsupported(method)),
        }
    }

    async fn ask(&self, page: &str, what: &str, with: Option<Value>) -> Result<Value, String> {
        let with = with.map(|value| value.to_string()).unwrap_or_default();
        let reply = self
            .pages
            .evaluate(
                page,
                World::Forge,
                &format!(
                    "(() => {{ try {{ return JSON.stringify({{ ok: forgePage.{what}({with}) }}); }} catch (error) {{ return JSON.stringify({{ error: String(error && error.message || error) }}); }} }})()"
                ),
            )
            .await?;
        let reply: Value = reply
            .as_str()
            .and_then(|reply| serde_json::from_str(reply).ok())
            .ok_or("the page is still loading; try again in a moment")?;
        if let Some(error) = reply.get("error").and_then(Value::as_str) {
            return Err(error.to_owned());
        }
        match reply.get("ok").and_then(Value::as_str) {
            Some("") | None => Ok(Value::Null),
            Some(body) => serde_json::from_str(body).map_err(|err| format!("page reply: {err}")),
        }
    }

    async fn whole_page(&self, page: &str, format: ShotFormat) -> Result<Vec<u8>, String> {
        let taken = tokio::time::timeout(WHOLE_PAGE_WAIT, self.strips(page))
            .await
            .unwrap_or_else(|_| Err("the whole page took too long to photograph".into()));
        let restored = self.ask(page, "strip", None).await;
        let (strips, width, height) = taken?;
        restored?;
        tokio::task::spawn_blocking(move || join_strips(&strips, width, height, format))
            .await
            .map_err(|err| format!("join the screenshot: {err}"))?
    }

    async fn strips(&self, page: &str) -> Result<(Vec<Strip>, f64, f64), String> {
        let size = area(&self.ask(page, "size", None).await?).ok_or("the page has no size yet")?;
        let height = size.height;
        let mut document = None;
        let mut strips: Vec<Strip> = Vec::new();
        let mut done = 0.0;
        loop {
            let at = self.ask(page, "strip", Some(json!(done))).await?;
            tokio::time::sleep(STRIP_SETTLE).await;
            let (top, width) = (number(&at, "y"), number(&at, "width"));
            let part = area(&json!({
                "x": 0,
                "y": 0,
                "width": width,
                "height": number(&at, "height").min(height - top),
            }))
            .ok_or("the page has no size yet")?;
            if *document.get_or_insert(number(&at, "document")) != number(&at, "document") {
                return Err("the page changed while it was photographed; try again".into());
            }
            if !strips.is_empty() && top + part.height <= done {
                return Ok((strips, width, height));
            }
            let picture = self
                .pages
                .screenshot(page, Some(part), ShotFormat::Png)
                .await?;
            strips.push((top, picture));
            let bottom = top + part.height;
            if bottom + 0.5 >= height {
                return Ok((strips, width, height));
            }
            done = bottom;
        }
    }

    fn start_cast(&self, page: &str, format: ShotFormat) {
        let pages = self.pages.clone();
        let out = self.out.clone();
        let id = page.to_owned();
        let cast = tokio::spawn(async move {
            let session = session_id(&id);
            let mut frame = 0_u64;
            while !out.is_closed() {
                if let Ok(jpeg) = pages.screenshot(&id, None, format).await {
                    frame += 1;
                    let data = base64::engine::general_purpose::STANDARD.encode(jpeg);
                    let event = message(
                        Some(&session),
                        "Page.screencastFrame",
                        json!({ "data": data, "sessionId": frame, "metadata": {} }),
                    );
                    if out.send(event).await.is_err() {
                        return;
                    }
                }
                tokio::time::sleep(CAST_EVERY).await;
            }
        });
        if let Some(old) = locked(&self.casts).insert(page.to_owned(), cast) {
            old.abort();
        }
    }
}

type Strip = (f64, Vec<u8>);

#[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
fn join_strips(
    strips: &[Strip],
    width: f64,
    height: f64,
    format: ShotFormat,
) -> Result<Vec<u8>, String> {
    let bad = |err: image::ImageError| format!("join the screenshot: {err}");
    let mut whole = image::RgbImage::new(0, 0);
    let mut scale = 1.0;
    let mut end = 0;
    for (top, png) in strips {
        let part = image::load_from_memory_with_format(png, image::ImageFormat::Png)
            .map_err(bad)?
            .to_rgb8();
        if whole.is_empty() {
            scale = f64::from(part.width()) / width;
            whole = image::RgbImage::new(part.width(), (height * scale).ceil() as u32);
        }
        let top = (top * scale).round() as u32;
        end = end.max(top + part.height());
        image::imageops::replace(&mut whole, &part, 0, i64::from(top));
    }
    let end = end.min(whole.height());
    let whole = image::imageops::crop_imm(&whole, 0, 0, whole.width(), end).to_image();
    let mut out = std::io::Cursor::new(Vec::new());
    match format {
        ShotFormat::Png => whole.write_to(&mut out, image::ImageFormat::Png),
        ShotFormat::Jpeg { quality } => whole.write_with_encoder(
            image::codecs::jpeg::JpegEncoder::new_with_quality(&mut out, quality),
        ),
    }
    .map_err(bad)?;
    Ok(out.into_inner())
}

fn node(params: &Value) -> Result<Value, String> {
    params
        .get("backendNodeId")
        .and_then(Value::as_u64)
        .map(Value::from)
        .ok_or_else(|| "backendNodeId is missing".to_owned())
}

fn unsupported(method: &str) -> String {
    format!("{method} is not available in the macOS web view")
}

#[derive(Default)]
pub struct RecordLimit {
    second: Option<Instant>,
    records: u32,
}

impl RecordLimit {
    pub fn admit(&mut self, now: Instant) -> bool {
        if self
            .second
            .is_none_or(|start| now.duration_since(start) >= Duration::from_secs(1))
        {
            self.second = Some(now);
            self.records = 0;
        }
        self.records += 1;
        self.records <= RECORDS_PER_SECOND
    }
}

#[derive(Default)]
struct Translator {
    documents: HashMap<String, u64>,
    next_document: u64,
    next_popup: u64,
}

impl Translator {
    fn document(&self, page: &str) -> String {
        format!(
            "document-{}",
            self.documents.get(page).copied().unwrap_or(0)
        )
    }

    fn translate(&mut self, page: &str, event: PageEvent) -> Vec<String> {
        let session = session_id(page);
        let on = |method: &str, params: Value| message(Some(&session), method, params);
        match event {
            PageEvent::Started { url } => {
                self.next_document += 1;
                self.documents.insert(page.to_owned(), self.next_document);
                let mut out = vec![on(
                    "Page.frameStartedLoading",
                    json!({ "frameId": MAIN_FRAME }),
                )];
                if !url.starts_with("about:") {
                    out.push(on(
                        "Network.requestWillBeSent",
                        json!({ "requestId": self.document(page), "type": "Document", "request": { "method": "GET", "url": url } }),
                    ));
                }
                out
            }
            PageEvent::Status { url, status } => vec![on(
                "Network.responseReceived",
                json!({ "requestId": self.document(page), "type": "Document", "response": { "url": url, "status": status } }),
            )],
            PageEvent::Committed { url } => vec![on(
                "Page.frameNavigated",
                json!({ "frame": { "id": MAIN_FRAME, "url": url } }),
            )],
            PageEvent::Loaded => vec![
                on(
                    "Network.loadingFinished",
                    json!({ "requestId": self.document(page) }),
                ),
                on("Page.loadEventFired", json!({})),
            ],
            PageEvent::Failed { error } => vec![
                on(
                    "Network.loadingFailed",
                    json!({ "requestId": self.document(page), "errorText": error }),
                ),
                on("Page.loadEventFired", json!({})),
            ],
            PageEvent::Info { url, title } => vec![message(
                None,
                "Target.targetInfoChanged",
                json!({ "targetInfo": target_info(&PageInfo { id: page.to_owned(), url, title }) }),
            )],
            PageEvent::Popup { url } => {
                self.next_popup += 1;
                vec![message(
                    None,
                    "Target.targetCreated",
                    json!({ "targetInfo": {
                        "targetId": format!("popup-{}", self.next_popup),
                        "type": "page",
                        "title": "",
                        "url": url,
                        "openerId": page,
                    } }),
                )]
            }
            PageEvent::Dialog { message } => vec![on(
                "Page.javascriptDialogOpening",
                json!({ "message": message }),
            )],
            PageEvent::FileChooser => vec![on("Page.fileChooserOpened", json!({}))],
            PageEvent::Crashed => vec![on(
                "Runtime.exceptionThrown",
                json!({ "exceptionDetails": { "text": "the page stopped working; open it again" } }),
            )],
            PageEvent::Log { record } => {
                if record.len() > LOG_RECORD_MAX {
                    return Vec::new();
                }
                serde_json::from_str::<Value>(&record)
                    .ok()
                    .and_then(|record| log_event(&record))
                    .map(|(method, params)| on(method, params))
                    .into_iter()
                    .collect()
            }
            PageEvent::Closed => vec![message(
                None,
                "Target.targetDestroyed",
                json!({ "targetId": page }),
            )],
        }
    }
}

fn log_event(record: &Value) -> Option<(&'static str, Value)> {
    let field = |key: &str| record.get(key).and_then(Value::as_str);
    match field("k")? {
        "console" => Some((
            "Runtime.consoleAPICalled",
            json!({ "type": field("level")?, "args": [{ "type": "string", "value": field("text")? }] }),
        )),
        "error" => Some((
            "Runtime.exceptionThrown",
            json!({ "exceptionDetails": { "text": field("text")? } }),
        )),
        "net" => {
            let request = format!("page-{}", record.get("id")?.as_u64()?);
            match field("phase")? {
                "start" => Some((
                    "Network.requestWillBeSent",
                    json!({
                        "requestId": request,
                        "type": field("type").filter(|kind| *kind != "Document").unwrap_or("other"),
                        "request": { "method": field("method")?, "url": field("url")? },
                    }),
                )),
                "done" => Some((
                    "Network.loadingFinished",
                    json!({
                        "requestId": request,
                        "encodedDataLength": record.get("size").and_then(Value::as_u64),
                        "status": record.get("status").and_then(Value::as_u64).filter(|status| *status > 0),
                        "durationMs": record.get("ms").and_then(Value::as_u64),
                    }),
                )),
                "fail" => Some((
                    "Network.loadingFailed",
                    json!({ "requestId": request, "errorText": field("error")? }),
                )),
                _ => None,
            }
        }
        _ => None,
    }
}
