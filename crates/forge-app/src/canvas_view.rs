use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{Receiver, Sender, channel};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::{Duration, SystemTime};

use forge_canvas::doc::{CSP, HOST_CSP, board_document};
use forge_canvas::ids::resolve_in_canvas;
use forge_core::ipc_artifacts::{BoardId, CanvasId};
use forge_ui::artifacts::host::{HostCmd, HostMsg, parse_host_message};

pub const SCHEME: &str = "forgecanvas";
const HOST_HTML: &str = include_str!("../assets/canvas-host.html");
const HOST_JS: &str = include_str!("../assets/canvas-host.js");
const VIEW_MATH_JS: &str = include_str!("../assets/canvas-view-math.js");
const FILE_MAX: u64 = 16 * 1024 * 1024;
const POLL_EVERY: Duration = Duration::from_millis(100);
pub const SHARED_FILES: [&str; 2] = ["canvas.css", "canvas.json"];

#[cfg(windows)]
const CANVAS_WEBVIEW2_ARGS: &str = "--disable-features=msWebOOUI,msPdfOOUI,msSmartScreenProtection";

pub const fn origin() -> &'static str {
    if cfg!(windows) {
        "http://forgecanvas.localhost"
    } else {
        "forgecanvas://host"
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Reply {
    pub status: u16,
    pub mime: &'static str,
    pub body: Vec<u8>,
    pub csp: &'static str,
}

impl Reply {
    fn ok(mime: &'static str, body: impl Into<Vec<u8>>) -> Self {
        Reply {
            status: 200,
            mime,
            body: body.into(),
            csp: CSP,
        }
    }

    fn host(mime: &'static str, body: impl Into<Vec<u8>>) -> Self {
        Reply {
            csp: HOST_CSP,
            ..Reply::ok(mime, body)
        }
    }

    fn not_found() -> Self {
        Reply {
            status: 404,
            mime: "text/plain; charset=utf-8",
            body: b"not found".to_vec(),
            csp: CSP,
        }
    }

    pub fn headers(&self) -> [(&'static str, String); 4] {
        [
            ("Content-Type", self.mime.to_owned()),
            ("Content-Security-Policy", self.csp.to_owned()),
            ("X-Content-Type-Options", "nosniff".to_owned()),
            ("Cache-Control", "no-store".to_owned()),
        ]
    }
}

fn file_mime(rel: &str) -> Option<&'static str> {
    let ext = rel.rsplit_once('.')?.1.to_ascii_lowercase();
    Some(match ext.as_str() {
        "png" => "image/png",
        "jpg" | "jpeg" => "image/jpeg",
        "gif" => "image/gif",
        "webp" => "image/webp",
        "svg" => "image/svg+xml",
        "css" => "text/css; charset=utf-8",
        "woff2" => "font/woff2",
        "woff" => "font/woff",
        _ => return None,
    })
}

fn read_text(path: &Path) -> Option<String> {
    let meta = std::fs::metadata(path).ok()?;
    if !meta.is_file() || meta.len() > FILE_MAX {
        return None;
    }
    std::fs::read_to_string(path).ok()
}

fn board_reply(root: &Path, name: &str) -> Reply {
    let Ok(id) = BoardId::try_from(name) else {
        return Reply::not_found();
    };
    let rel = format!("boards/{}.html", id.as_str());
    let Some(fragment) = resolve_in_canvas(root, &rel)
        .ok()
        .and_then(|path| read_text(&path))
    else {
        return Reply::not_found();
    };
    let css = resolve_in_canvas(root, "canvas.css")
        .ok()
        .and_then(|path| read_text(&path));
    let base = format!("{}/files/", origin());
    Reply::ok(
        "text/html; charset=utf-8",
        board_document(&fragment, css.as_deref(), &base),
    )
}

fn file_reply(root: &Path, rel: &str) -> Reply {
    if rel.is_empty() || rel.contains(['%', '\\', '?', '#']) {
        return Reply::not_found();
    }
    let Some(mime) = file_mime(rel) else {
        return Reply::not_found();
    };
    let Ok(path) = resolve_in_canvas(root, rel) else {
        return Reply::not_found();
    };
    let Ok(meta) = std::fs::metadata(&path) else {
        return Reply::not_found();
    };
    if !meta.is_file() || meta.len() > FILE_MAX {
        return Reply::not_found();
    }
    match std::fs::read(&path) {
        Ok(bytes) => Reply::ok(mime, bytes),
        Err(_) => Reply::not_found(),
    }
}

pub fn serve(path: &str, root: Option<&Path>) -> Reply {
    match path {
        "/" | "/canvas-host.html" => return Reply::host("text/html; charset=utf-8", HOST_HTML),
        "/canvas-host.js" => {
            return Reply::host("text/javascript; charset=utf-8", HOST_JS);
        }
        "/canvas-view-math.js" => {
            return Reply::host("text/javascript; charset=utf-8", VIEW_MATH_JS);
        }
        _ => {}
    }
    let Some(root) = root else {
        return Reply::not_found();
    };
    if let Some(name) = path
        .strip_prefix("/boards/")
        .and_then(|rest| rest.strip_suffix(".html"))
    {
        return board_reply(root, name);
    }
    if let Some(rel) = path.strip_prefix("/files/") {
        return file_reply(root, rel);
    }
    Reply::not_found()
}

pub fn navigation_allowed(url: &str) -> bool {
    let base = origin();
    url == base
        || url
            .strip_prefix(base)
            .is_some_and(|rest| rest.starts_with('/'))
}

pub fn ipc_allowed(url: &str) -> bool {
    navigation_allowed(url)
}

#[cfg_attr(target_os = "linux", allow(dead_code))]
pub fn new_window_allowed(_url: &str) -> bool {
    false
}

#[cfg_attr(target_os = "linux", allow(dead_code))]
pub fn download_allowed(_url: &str) -> bool {
    false
}

pub fn accept_ipc(raw: &str) -> Option<HostMsg> {
    match parse_host_message(raw) {
        Ok(message) => Some(message),
        Err(error) => {
            tracing::debug!(target: "forge::canvas", %error, "canvas view message dropped");
            None
        }
    }
}

pub fn canvas_profile(project: &Path) -> Result<PathBuf, String> {
    let dirs = forge_paths::project::ProjectDirs::open(project).map_err(|err| err.to_string())?;
    let profile = dirs.canvas_view_profile();
    if crate::webviews::is_forge_profile(&profile) {
        Ok(profile)
    } else {
        Err(format!(
            "refused a canvas profile outside .forge: {}",
            profile.display()
        ))
    }
}

pub fn canvas_root(project: &Path, canvas: &CanvasId) -> Result<PathBuf, String> {
    let dirs = forge_paths::project::ProjectDirs::open(project).map_err(|err| err.to_string())?;
    Ok(forge_canvas::ids::CanvasPaths::at(&dirs, canvas)
        .root()
        .to_path_buf())
}

pub fn scan_boards(root: &Path) -> BTreeMap<String, SystemTime> {
    let mut found = BTreeMap::new();
    for name in SHARED_FILES {
        if let Ok(modified) = std::fs::metadata(root.join(name)).and_then(|meta| meta.modified()) {
            found.insert(name.to_owned(), modified);
        }
    }
    let Ok(entries) = std::fs::read_dir(root.join("boards")) else {
        return found;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        if path.extension().and_then(|ext| ext.to_str()) != Some("html") {
            continue;
        }
        let Some(stem) = path.file_stem().and_then(|stem| stem.to_str()) else {
            continue;
        };
        if let Ok(modified) = entry.metadata().and_then(|meta| meta.modified()) {
            found.insert(stem.to_owned(), modified);
        }
    }
    found
}

pub fn changed_boards(
    before: &BTreeMap<String, SystemTime>,
    now: &BTreeMap<String, SystemTime>,
) -> Vec<String> {
    now.iter()
        .filter(|(name, stamp)| before.get(*name) != Some(*stamp))
        .map(|(name, _)| name.clone())
        .collect()
}

fn locked<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

pub type SharedRoot = Arc<Mutex<Option<PathBuf>>>;

pub struct Poller {
    stop: Arc<AtomicBool>,
    changes: Receiver<Vec<String>>,
}

impl Poller {
    pub fn start(root: SharedRoot, ctx: egui::Context) -> Self {
        let stop = Arc::new(AtomicBool::new(false));
        let (tx, changes) = channel();
        let flag = stop.clone();
        let spawned = std::thread::Builder::new()
            .name("forge-canvas-watch".into())
            .spawn(move || watch(&root, &flag, &tx, &ctx));
        if let Err(error) = spawned {
            tracing::warn!(target: "forge::canvas", %error, "canvas file watcher not started");
        }
        Poller { stop, changes }
    }

    pub fn drain(&self) -> Vec<String> {
        let mut out: Vec<String> = Vec::new();
        while let Ok(names) = self.changes.try_recv() {
            for name in names {
                if !out.contains(&name) {
                    out.push(name);
                }
            }
        }
        out
    }
}

impl Drop for Poller {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
    }
}

fn watch(root: &SharedRoot, stop: &AtomicBool, tx: &Sender<Vec<String>>, ctx: &egui::Context) {
    let mut watching: Option<PathBuf> = None;
    let mut before = BTreeMap::new();
    while !stop.load(Ordering::Relaxed) {
        let current = locked(root).clone();
        if let Some(path) = &current {
            let now = scan_boards(path);
            if watching.as_ref() == Some(path) {
                let changed = changed_boards(&before, &now);
                if !changed.is_empty() {
                    if tx.send(changed).is_err() {
                        return;
                    }
                    ctx.request_repaint();
                }
            }
            before = now;
        }
        watching = current;
        std::thread::sleep(POLL_EVERY);
    }
}

pub struct Frame<'a> {
    pub window: &'a eframe::Frame,
    pub ctx: &'a egui::Context,
    pub target: Option<(PathBuf, CanvasId)>,
    pub rect: Option<egui::Rect>,
    pub covered: bool,
    pub press: Option<egui::Pos2>,
    pub cmds: Vec<HostCmd>,
}

#[derive(Default)]
pub struct Output {
    pub msgs: Vec<HostMsg>,
    pub changed: Vec<String>,
}

#[cfg(any(windows, target_os = "macos"))]
pub use native::CanvasHost;

#[cfg(target_os = "linux")]
pub use crate::linux::canvas::CanvasHost;

#[cfg(not(any(windows, target_os = "macos", target_os = "linux")))]
pub use fallback::CanvasHost;

#[cfg(any(windows, target_os = "macos"))]
mod native {
    use std::borrow::Cow;

    use forge_ui::artifacts::host::script_for;
    use wry::NewWindowResponse;

    use super::{
        Frame, Output, Poller, SharedRoot, canvas_profile, canvas_root, download_allowed,
        ipc_allowed, locked, navigation_allowed, new_window_allowed, origin, serve,
    };
    use crate::webviews::{PhysicalBounds, physical_bounds};

    use std::path::{Path, PathBuf};
    use std::sync::mpsc::{Receiver, Sender, channel};
    use std::sync::{Arc, Mutex};

    struct Live {
        view: wry::WebView,
        project: PathBuf,
        bounds: Option<PhysicalBounds>,
        visible: bool,
    }

    pub struct CanvasHost {
        live: Option<Live>,
        context: Option<wry::WebContext>,
        root: SharedRoot,
        poller: Option<Poller>,
        ipc_tx: Sender<String>,
        ipc_rx: Receiver<String>,
        current: Option<(PathBuf, String)>,
        problem: Option<String>,
    }

    impl Default for CanvasHost {
        fn default() -> Self {
            let (ipc_tx, ipc_rx) = channel();
            CanvasHost {
                live: None,
                context: None,
                root: Arc::new(Mutex::new(None)),
                poller: None,
                ipc_tx,
                ipc_rx,
                current: None,
                problem: None,
            }
        }
    }

    fn wry_rect(bounds: PhysicalBounds) -> wry::Rect {
        wry::Rect {
            position: wry::dpi::PhysicalPosition::new(bounds.x, bounds.y).into(),
            size: wry::dpi::PhysicalSize::new(bounds.width, bounds.height).into(),
        }
    }

    fn respond(reply: super::Reply) -> wry::http::Response<Cow<'static, [u8]>> {
        let mut builder = wry::http::Response::builder().status(reply.status);
        for (name, value) in reply.headers() {
            builder = builder.header(name, value);
        }
        builder
            .body(Cow::Owned(reply.body))
            .unwrap_or_else(|_| wry::http::Response::new(Cow::Borrowed(&[][..])))
    }

    fn start_server(root: SharedRoot) -> Option<Sender<(String, wry::RequestAsyncResponder)>> {
        let (tx, rx) = channel::<(String, wry::RequestAsyncResponder)>();
        let spawned = std::thread::Builder::new()
            .name("forge-canvas-serve".into())
            .spawn(move || {
                while let Ok((path, responder)) = rx.recv() {
                    let current = locked(&root).clone();
                    responder.respond(respond(serve(&path, current.as_deref())));
                }
            });
        match spawned {
            Ok(_) => Some(tx),
            Err(error) => {
                tracing::warn!(target: "forge::canvas", %error, "canvas file server not started");
                None
            }
        }
    }

    #[cfg(windows)]
    fn remove_stale_files(profile: &Path) {
        let port_file =
            forge_browser::attach::webview_user_data_dir(profile).join("DevToolsActivePort");
        if let Err(error) = std::fs::remove_file(&port_file)
            && error.kind() != std::io::ErrorKind::NotFound
        {
            tracing::debug!(target: "forge::canvas", %error, "stale port file not removed");
        }
    }

    impl CanvasHost {
        pub fn problem(&self) -> Option<String> {
            self.problem.clone()
        }

        fn create(
            &mut self,
            frame: &Frame<'_>,
            project: &Path,
            bounds: PhysicalBounds,
        ) -> Result<(), String> {
            let started = std::time::Instant::now();
            let profile = canvas_profile(project)?;
            std::fs::create_dir_all(&profile)
                .map_err(|err| format!("create {}: {err}", profile.display()))?;
            #[cfg(windows)]
            remove_stale_files(&profile);
            self.live = None;
            self.context = Some(wry::WebContext::new(Some(profile)));
            let Some(context) = self.context.as_mut() else {
                return Err("no web context".to_owned());
            };
            let server = start_server(self.root.clone())
                .ok_or_else(|| "the canvas file server did not start".to_owned())?;
            let server = Mutex::new(server);
            let tx = self.ipc_tx.clone();
            let ctx = frame.ctx.clone();
            let builder = wry::WebViewBuilder::new_with_web_context(context)
                .with_asynchronous_custom_protocol(
                    super::SCHEME.to_owned(),
                    move |_, request, responder| {
                        let path = request.uri().path().to_owned();
                        let _ = locked(&server).send((path, responder));
                    },
                )
                .with_url(format!("{}/", origin()))
                .with_navigation_handler(|url| navigation_allowed(&url))
                .with_new_window_req_handler(|url, _| {
                    if new_window_allowed(&url) {
                        NewWindowResponse::Allow
                    } else {
                        NewWindowResponse::Deny
                    }
                })
                .with_download_started_handler(|url, _| download_allowed(&url))
                .with_ipc_handler(move |request| {
                    if ipc_allowed(&request.uri().to_string()) {
                        let _ = tx.send(request.body().clone());
                        ctx.request_repaint();
                    }
                })
                .with_bounds(wry_rect(bounds))
                .with_visible(false)
                .with_focused(false);
            #[cfg(windows)]
            let builder = {
                use wry::WebViewBuilderExtWindows as _;
                builder.with_additional_browser_args(super::CANVAS_WEBVIEW2_ARGS)
            };
            let view = builder
                .build_as_child(frame.window)
                .map_err(|err| format!("build web view: {err}"))?;
            tracing::info!(
                target: "forge::canvas",
                ui_thread_ms = started.elapsed().as_millis() as u64,
                "canvas web view created as a child of the Forge window"
            );
            self.live = Some(Live {
                view,
                project: project.to_path_buf(),
                bounds: Some(bounds),
                visible: false,
            });
            Ok(())
        }

        fn follow_target(&mut self, frame: &Frame<'_>) {
            let key = frame
                .target
                .as_ref()
                .map(|(project, canvas)| (project.clone(), canvas.to_string()));
            if key == self.current {
                return;
            }
            self.current = key;
            let root = frame
                .target
                .as_ref()
                .and_then(|(project, canvas)| canvas_root(project, canvas).ok());
            *locked(&self.root) = root;
            if self.poller.is_none() && frame.target.is_some() {
                self.poller = Some(Poller::start(self.root.clone(), frame.ctx.clone()));
            }
            let project_changed = match (&self.live, &frame.target) {
                (Some(live), Some((project, _))) => &live.project != project,
                _ => false,
            };
            if project_changed {
                self.live = None;
                return;
            }
            if let (Some(live), Some(_)) = (&self.live, &frame.target)
                && let Err(error) = live.view.load_url(&format!("{}/", origin()))
            {
                tracing::warn!(target: "forge::canvas", %error, "canvas host page not reloaded");
            }
        }

        fn place(live: &mut Live, bounds: Option<PhysicalBounds>, show: bool) {
            if !show || bounds.is_none() {
                if live.visible {
                    if let Err(error) = live.view.focus_parent() {
                        tracing::debug!(target: "forge::canvas", %error, "focus not returned");
                    }
                    if live.view.set_visible(false).is_ok() {
                        live.visible = false;
                    }
                }
                return;
            }
            if let Some(bounds) = bounds
                && live.bounds != Some(bounds)
                && live.view.set_bounds(wry_rect(bounds)).is_ok()
            {
                live.bounds = Some(bounds);
            }
            if !live.visible && live.view.set_visible(true).is_ok() {
                live.visible = true;
            }
        }

        pub fn sync(&mut self, frame: Frame<'_>) -> Output {
            self.follow_target(&frame);
            let bounds = frame
                .rect
                .and_then(|rect| physical_bounds(rect, frame.ctx.pixels_per_point()));
            let show = frame.target.is_some() && frame.rect.is_some() && !frame.covered;
            if self.live.is_none()
                && show
                && self.problem.is_none()
                && let (Some((project, _)), Some(bounds)) = (&frame.target, bounds)
                && let Err(error) = self.create(&frame, project, bounds)
            {
                tracing::warn!(target: "forge::canvas", %error, "canvas web view not created");
                self.problem = Some(crate::webviews::view_problem(&error));
            }
            if let Some(live) = &mut self.live {
                Self::place(live, bounds, show);
                if let (Some(press), Some(rect)) = (frame.press, frame.rect)
                    && !rect.contains(press)
                    && let Err(error) = live.view.focus_parent()
                {
                    tracing::debug!(target: "forge::canvas", %error, "focus not returned");
                }
                for cmd in &frame.cmds {
                    if let Some(script) = script_for(cmd)
                        && let Err(error) = live.view.evaluate_script(&script)
                    {
                        tracing::debug!(target: "forge::canvas", %error, "canvas command not delivered");
                    }
                }
            }
            let mut out = Output::default();
            while let Ok(raw) = self.ipc_rx.try_recv() {
                if let Some(message) = super::accept_ipc(&raw) {
                    out.msgs.push(message);
                }
            }
            if let Some(poller) = &self.poller {
                out.changed = poller.drain();
            }
            out
        }
    }
}

#[cfg(not(any(windows, target_os = "macos", target_os = "linux")))]
mod fallback {
    use super::{Frame, Output};

    #[derive(Default)]
    pub struct CanvasHost {
        problem: Option<String>,
    }

    impl CanvasHost {
        pub fn problem(&self) -> Option<String> {
            self.problem.clone()
        }

        pub fn sync(&mut self, frame: Frame<'_>) -> Output {
            if frame.rect.is_some() && self.problem.is_none() {
                self.problem =
                    Some("This platform has no system web view for the canvas.".to_owned());
            }
            Output::default()
        }
    }
}
