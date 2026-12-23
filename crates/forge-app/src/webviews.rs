use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use forge_core::browser::{TabId, TabOwner};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PhysicalBounds {
    pub x: i32,
    pub y: i32,
    pub width: u32,
    pub height: u32,
}

pub fn physical_bounds(rect: egui::Rect, pixels_per_point: f32) -> Option<PhysicalBounds> {
    let min = (rect.min.to_vec2() * pixels_per_point).round();
    let max = (rect.max.to_vec2() * pixels_per_point).round();
    let width = max.x - min.x;
    let height = max.y - min.y;
    (width >= 1.0 && height >= 1.0 && min.x.is_finite() && min.y.is_finite()).then_some(
        PhysicalBounds {
            x: min.x as i32,
            y: min.y as i32,
            width: width as u32,
            height: height as u32,
        },
    )
}

const PARKED_SIZE: (f64, f64) = (1280.0, 800.0);

#[cfg_attr(not(target_os = "macos"), allow(dead_code))]
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct PagePlace {
    pub x: f64,
    pub y: f64,
    pub width: f64,
    pub height: f64,
    pub zoom: f64,
}

#[cfg_attr(not(target_os = "macos"), allow(dead_code))]
pub fn page_place(
    pane: Option<(f64, f64, f64, f64)>,
    last_size: Option<(f64, f64)>,
    device: Option<(u32, u32)>,
) -> PagePlace {
    let device = device.map(|(width, height)| (f64::from(width), f64::from(height)));
    let Some((x, y, pane_width, pane_height)) = pane else {
        let (width, height) = device.or(last_size).unwrap_or(PARKED_SIZE);
        return PagePlace {
            x: -(width + 4_000.0),
            y: 0.0,
            width,
            height,
            zoom: 1.0,
        };
    };
    let Some((width, height)) = device else {
        return PagePlace {
            x,
            y,
            width: pane_width,
            height: pane_height,
            zoom: 1.0,
        };
    };
    let zoom = (pane_width / width)
        .min(pane_height / height)
        .clamp(0.1, 1.0);
    PagePlace {
        x: x + ((pane_width - width * zoom) / 2.0).max(0.0),
        y,
        width: width * zoom,
        height: height * zoom,
        zoom,
    }
}

#[cfg(windows)]
pub const WEBVIEW2_ARGS: &str =
    "--disable-features=msWebOOUI,msPdfOOUI,msSmartScreenProtection --remote-debugging-port=0";

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ViewCommand {
    Open {
        tab: TabId,
        owner: TabOwner,
        profile: PathBuf,
        url: String,
    },
    Close {
        tab: TabId,
    },
    CloseAll,
}

pub trait NativeView {
    fn set_bounds(&mut self, bounds: PhysicalBounds) -> Result<(), String>;
    fn set_visible(&mut self, visible: bool) -> Result<(), String>;
    fn focus_parent(&self);
}

pub struct ViewRequest<'a> {
    pub tab: TabId,
    pub owner: TabOwner,
    pub profile: &'a Path,
    pub url: &'a str,
    pub bounds: PhysicalBounds,
}

struct Slot<V> {
    view: V,
    bounds: PhysicalBounds,
    visible: bool,
}

const FIRST_BOUNDS: PhysicalBounds = PhysicalBounds {
    x: 0,
    y: 0,
    width: 800,
    height: 600,
};

pub struct ViewSet<V> {
    slots: BTreeMap<TabId, Slot<V>>,
    last_bounds: PhysicalBounds,
}

impl<V> Default for ViewSet<V> {
    fn default() -> Self {
        ViewSet {
            slots: BTreeMap::new(),
            last_bounds: FIRST_BOUNDS,
        }
    }
}

impl<V: NativeView> ViewSet<V> {
    pub fn apply(
        &mut self,
        commands: Vec<ViewCommand>,
        mut create: impl FnMut(ViewRequest<'_>) -> Result<V, String>,
    ) -> Vec<(TabId, String)> {
        let mut failures = Vec::new();
        for command in commands {
            match command {
                ViewCommand::Open {
                    tab,
                    owner,
                    profile,
                    url,
                } => {
                    if self.slots.contains_key(&tab) {
                        continue;
                    }
                    let bounds = self.last_bounds;
                    match create(ViewRequest {
                        tab,
                        owner,
                        profile: &profile,
                        url: &url,
                        bounds,
                    }) {
                        Ok(view) => {
                            self.slots.insert(
                                tab,
                                Slot {
                                    view,
                                    bounds,
                                    visible: false,
                                },
                            );
                        }
                        Err(error) => failures.push((tab, error)),
                    }
                }
                ViewCommand::Close { tab } => {
                    self.slots.remove(&tab);
                }
                ViewCommand::CloseAll => self.slots.clear(),
            }
        }
        failures
    }

    pub fn show(&mut self, shown: Option<(TabId, PhysicalBounds)>) {
        if let Some((_, bounds)) = shown {
            self.last_bounds = bounds;
        }
        let wanted = shown.filter(|(tab, _)| self.slots.contains_key(tab));
        for (tab, slot) in &mut self.slots {
            if slot.visible && wanted.is_none_or(|(shown, _)| shown != *tab) {
                slot.view.focus_parent();
                log_failure(slot.view.set_visible(false), "hide");
                slot.visible = false;
            }
        }
        let Some((tab, bounds)) = wanted else {
            return;
        };
        let Some(slot) = self.slots.get_mut(&tab) else {
            return;
        };
        if slot.bounds != bounds && slot.view.set_bounds(bounds).is_ok() {
            slot.bounds = bounds;
        }
        if !slot.visible && slot.view.set_visible(true).is_ok() {
            slot.visible = true;
        }
    }

    pub fn focus_window(&self) {
        if let Some(slot) = self.slots.values().next() {
            slot.view.focus_parent();
        }
    }
}

fn log_failure(result: Result<(), String>, what: &str) {
    if let Err(error) = result {
        tracing::warn!(target: "forge::webview", %error, what, "web view change failed");
    }
}

pub fn is_forge_profile(profile: &Path) -> bool {
    let parts = profile
        .components()
        .map(|part| part.as_os_str().to_string_lossy().into_owned())
        .collect::<Vec<_>>();
    profile.is_absolute()
        && parts
            .windows(2)
            .any(|pair| pair[0] == ".forge" && pair[1] == "browser")
}

pub fn view_problem(error: &str) -> String {
    if cfg!(windows) {
        format!(
            "The browser view could not start ({error}). It needs the Microsoft Edge WebView2 Runtime; if it is missing or too old on this PC, install it from Microsoft, then restart Forge."
        )
    } else {
        format!("The browser view could not start ({error}).")
    }
}

#[derive(Default)]
pub struct WebViews {
    #[cfg(any(windows, target_os = "macos"))]
    set: ViewSet<native::PageView>,
    #[cfg(any(windows, target_os = "macos"))]
    host: native::Host,
    problem: Option<String>,
}

impl WebViews {
    pub fn problem(&self) -> Option<String> {
        self.problem.clone()
    }

    #[cfg(any(windows, target_os = "macos"))]
    pub fn apply(
        &mut self,
        window: &eframe::Frame,
        commands: Vec<ViewCommand>,
    ) -> Vec<(TabId, String)> {
        if commands.is_empty() {
            return Vec::new();
        }
        let host = &mut self.host;
        let problem = &mut self.problem;
        self.set.apply(commands, |request| {
            if let Some(problem) = problem.as_ref() {
                return Err(problem.clone());
            }
            let created = host.create(window, request);
            if let Err(error) = &created {
                tracing::warn!(target: "forge::webview", %error, "web view not created");
                *problem = Some(view_problem(error));
            }
            created
        })
    }

    #[cfg(not(any(windows, target_os = "macos")))]
    pub fn apply(
        &mut self,
        _window: &eframe::Frame,
        commands: Vec<ViewCommand>,
    ) -> Vec<(TabId, String)> {
        let message = "This platform has no system web view for the browser.".to_owned();
        let failures = commands
            .into_iter()
            .filter_map(|command| match command {
                ViewCommand::Open { tab, .. } => Some((tab, message.clone())),
                _ => None,
            })
            .collect::<Vec<_>>();
        if !failures.is_empty() {
            self.problem = Some(message);
        }
        failures
    }

    pub fn sync(
        &mut self,
        shown: Option<(TabId, egui::Rect)>,
        pixels_per_point: f32,
        press: Option<egui::Pos2>,
    ) {
        #[cfg(any(windows, target_os = "macos"))]
        {
            let target = shown.and_then(|(tab, rect)| {
                physical_bounds(rect, pixels_per_point).map(|bounds| (tab, bounds))
            });
            self.set.show(target);
            if press.is_some_and(|pos| !shown.is_some_and(|(_, rect)| rect.contains(pos))) {
                self.set.focus_window();
            }
        }
        #[cfg(not(any(windows, target_os = "macos")))]
        let _ = (shown, pixels_per_point, press);
    }
}

pub fn open_requested_download(ctx: &egui::Context) {
    let wanted = ctx.output(|output| {
        output.commands.iter().any(|command| {
            matches!(command, egui::OutputCommand::OpenUrl(open) if open.url == forge_ui::browser::WEBVIEW2_DOWNLOAD_URL)
        })
    });
    if !wanted {
        return;
    }
    #[cfg(windows)]
    let mut command = std::process::Command::new(forge_paths::os::explorer_program());
    #[cfg(not(windows))]
    let mut command = std::process::Command::new("/usr/bin/open");
    command.arg(forge_ui::browser::WEBVIEW2_DOWNLOAD_URL);
    forge_paths::os::hide_child_console(&mut command);
    if let Err(error) = command.spawn() {
        tracing::warn!(target: "forge::webview", %error, "download page not opened");
    }
}

#[cfg(any(windows, target_os = "macos"))]
mod native {
    use std::collections::{HashMap, HashSet};
    use std::path::PathBuf;

    use super::{NativeView, PhysicalBounds, ViewRequest};

    #[cfg(target_os = "macos")]
    use crate::mac_pages;

    pub struct PageView {
        #[cfg(target_os = "macos")]
        page: mac_pages::OpenPage,
        #[cfg(target_os = "macos")]
        pane: PhysicalBounds,
        webview: wry::WebView,
    }

    fn wry_rect(bounds: PhysicalBounds) -> wry::Rect {
        wry::Rect {
            position: wry::dpi::PhysicalPosition::new(bounds.x, bounds.y).into(),
            size: wry::dpi::PhysicalSize::new(bounds.width, bounds.height).into(),
        }
    }

    #[cfg(target_os = "macos")]
    impl NativeView for PageView {
        fn set_bounds(&mut self, bounds: PhysicalBounds) -> Result<(), String> {
            self.pane = bounds;
            self.page.set_pane(Some(bounds));
            Ok(())
        }

        fn set_visible(&mut self, visible: bool) -> Result<(), String> {
            self.page.set_pane(visible.then_some(self.pane));
            Ok(())
        }

        fn focus_parent(&self) {
            if let Err(error) = self.webview.focus_parent() {
                tracing::debug!(target: "forge::webview", %error, "focus not returned to the window");
            }
        }
    }

    #[cfg(windows)]
    impl NativeView for PageView {
        fn set_bounds(&mut self, bounds: PhysicalBounds) -> Result<(), String> {
            self.webview
                .set_bounds(wry_rect(bounds))
                .map_err(|err| err.to_string())
        }

        fn set_visible(&mut self, visible: bool) -> Result<(), String> {
            self.webview
                .set_visible(visible)
                .map_err(|err| err.to_string())
        }

        fn focus_parent(&self) {
            if let Err(error) = self.webview.focus_parent() {
                tracing::debug!(target: "forge::webview", %error, "focus not returned to the window");
            }
        }
    }

    #[derive(Default)]
    pub struct Host {
        contexts: HashMap<PathBuf, wry::WebContext>,
        started: HashSet<PathBuf>,
        #[cfg(target_os = "macos")]
        mac: MacLink,
    }

    #[cfg(target_os = "macos")]
    #[derive(Default)]
    struct MacLink {
        bridge: Option<forge_browser::bridge::Bridge>,
        events: forge_browser::bridge::PageEvents,
        stores: HashMap<PathBuf, objc2::rc::Retained<objc2_web_kit::WKWebsiteDataStore>>,
    }

    #[cfg(target_os = "macos")]
    impl MacLink {
        fn prepare(
            &mut self,
            request: &ViewRequest<'_>,
        ) -> Result<(mac_pages::NewPage, mac_pages::Prepared), String> {
            let mtm = mac_pages::main_thread()?;
            let agent = matches!(request.owner, forge_core::browser::TabOwner::Agent { .. });
            if self.bridge.is_none() {
                self.bridge = Some(forge_browser::bridge::Bridge::start(
                    std::sync::Arc::new(mac_pages::MacPages),
                    self.events.clone(),
                )?);
            }
            if let Some(bridge) = &self.bridge {
                bridge.offer(request.profile)?;
            }
            self.stores.retain(|profile, _| profile.exists());
            let store = agent.then(|| {
                self.stores
                    .entry(request.profile.to_path_buf())
                    .or_insert_with(|| mac_pages::agent_store(mtm))
                    .clone()
            });
            let page = mac_pages::NewPage {
                id: format!("page-{}", request.tab.0),
                profile: request.profile.to_path_buf(),
                url: request.url.to_owned(),
                parked: agent,
            };
            let prepared = mac_pages::prepare(mtm, &page, store.as_deref(), &self.events);
            Ok((page, prepared))
        }
    }

    impl Host {
        pub fn create(
            &mut self,
            window: &eframe::Frame,
            request: ViewRequest<'_>,
        ) -> Result<PageView, String> {
            let started = std::time::Instant::now();
            let first_in_profile = !self.started.contains(request.profile);
            let profile = request.profile.to_path_buf();
            if !super::is_forge_profile(&profile) {
                return Err(format!(
                    "refused a browser profile outside .forge: {}",
                    profile.display()
                ));
            }
            if !self.started.contains(&profile) {
                std::fs::create_dir_all(&profile)
                    .map_err(|err| format!("create {}: {err}", profile.display()))?;
                #[cfg(windows)]
                remove_stale_port_file(&profile)?;
                self.started.insert(profile.clone());
            }
            let context = self
                .contexts
                .entry(profile.clone())
                .or_insert_with(|| wry::WebContext::new(Some(profile.clone())));
            let builder = wry::WebViewBuilder::new_with_web_context(context)
                .with_bounds(wry_rect(request.bounds))
                .with_focused(false);
            #[cfg(windows)]
            let builder = {
                use wry::WebViewBuilderExtWindows as _;
                builder
                    .with_url(request.url)
                    .with_visible(false)
                    .with_additional_browser_args(super::WEBVIEW2_ARGS)
            };
            #[cfg(target_os = "macos")]
            let (page, prepared) = self.mac.prepare(&request)?;
            #[cfg(target_os = "macos")]
            let builder = {
                use wry::WebViewBuilderExtMacos as _;
                builder.with_webview_configuration(prepared.configuration.clone())
            };
            let webview = builder
                .build_as_child(window)
                .map_err(|err| format!("build web view: {err}"))?;
            #[cfg(target_os = "macos")]
            let page = {
                use wry::WebViewExtMacOS as _;
                mac_pages::open(page, prepared, webview.webview().into_super())?
            };
            tracing::debug!(
                target: "forge::browser::timing",
                tab = request.tab.0,
                ui_thread_ms = started.elapsed().as_millis(),
                first_in_profile,
                "new tab: web view built on the UI thread"
            );
            tracing::info!(
                target: "forge::webview",
                tab = request.tab.0,
                owner = ?request.owner,
                profile = %profile.display(),
                "web view created as a child of the Forge window"
            );
            Ok(PageView {
                #[cfg(target_os = "macos")]
                page,
                #[cfg(target_os = "macos")]
                pane: request.bounds,
                webview,
            })
        }
    }

    #[cfg(windows)]
    fn remove_stale_port_file(profile: &std::path::Path) -> Result<(), String> {
        let port_file =
            forge_browser::attach::webview_user_data_dir(profile).join("DevToolsActivePort");
        match std::fs::remove_file(&port_file) {
            Ok(()) => Ok(()),
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => Ok(()),
            Err(err) => Err(format!("remove {}: {err}", port_file.display())),
        }
    }
}
