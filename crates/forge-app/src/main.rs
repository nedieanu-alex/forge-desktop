//! The `forge` binary: wiring only.
//! On Windows a GUI-subsystem program; which commands attach to a console is decided per command.
#![cfg_attr(all(windows, not(test)), windows_subsystem = "windows")]

mod agent_link;
mod browser_link;
mod canvas_view;
mod cli;
mod crash;
mod daemon_link;
mod data_folder;
mod data_move;
mod doctor;
mod gallery;
mod gpu_start;
mod index_cli;
mod link_stop;
#[cfg(target_os = "linux")]
mod linux;
mod logging;
#[cfg(target_os = "macos")]
mod mac_pages;
mod mcp_proxy;
mod mcp_serve;
mod open_links;
mod perf;
mod screenshot;
#[cfg(feature = "dev-ui-drive")]
mod ui_link;
mod webviews;
mod workspace_files;

use std::ffi::OsStr;
use std::process::ExitCode;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Instant;

use anyhow::Context as _;
use clap::Parser as _;
use forge_paths::DataDir;
use forge_ui::Shell;
use tracing::level_filters::LevelFilter;

use crate::cli::{Cli, Command};
use crate::screenshot::{ScreenshotDriver, ScreenshotStatus};

const WINDOW_ICON_PNG: &[u8] = include_bytes!("../../../design/logo/forge-256.png");

fn window_icon() -> anyhow::Result<egui::IconData> {
    let img = image::load_from_memory_with_format(WINDOW_ICON_PNG, image::ImageFormat::Png)
        .context("window icon is not a valid PNG")?
        .into_rgba8();
    let (width, height) = img.dimensions();
    Ok(egui::IconData {
        rgba: img.into_raw(),
        width,
        height,
    })
}

#[cfg(target_os = "linux")]
use linux::dialog as rfd;

/// How long a clean end may take before the process goes anyway: at logout the system does not
/// wait long, and it must not count as a crash.
const END_LIMIT: std::time::Duration = std::time::Duration::from_secs(5);

/// Ends this process cleanly when the system signals it. `close` asks it to finish.
fn end_on_signal(data: DataDir, kind: &'static str, close: impl FnOnce() + Send + 'static) {
    forge_paths::os::on_end_signal(move || {
        tracing::info!(kind, "asked to end by a signal");
        crash::clean_exit(&data, kind);
        close();
        std::thread::sleep(END_LIMIT);
        std::process::exit(0);
    });
}

struct ForgeApp {
    shell: Shell,
    ending: Arc<AtomicBool>,
    started: Instant,
    frames: u32,
    shown: (f64, Instant),
    screenshot: Option<ScreenshotDriver>,
    gallery: Option<gallery::Gallery>,
    picker: Option<std::sync::mpsc::Receiver<PickerResult>>,
    seo_report: Option<(String, String)>,
    brain_export: Option<(String, String)>,
    perf: perf::PerfMeter,
    webviews: webviews::WebViews,
    canvas: canvas_view::CanvasHost,
    canvas_state: (bool, bool),
    views: Option<browser_link::ViewChannel>,
    native_state: (bool, bool),
    srgb_target: bool,
    data_flag: bool,
    #[cfg(feature = "dev-ui-drive")]
    ui_drive: Option<(ui_link::UiLink, ui_link::UiPump)>,
}

/// What a background native picker thread resolved to. `None` means cancelled.
enum PickerResult {
    Folder(Option<std::path::PathBuf>),
    File(Option<std::path::PathBuf>),
    IndexDest(Option<std::path::PathBuf>),
    DataMoveDest(Option<std::path::PathBuf>),
    SkillFolder(Option<std::path::PathBuf>),
    SeoReport(Option<std::path::PathBuf>),
    BrainExport(Option<std::path::PathBuf>),
    VoiceFolder(Option<std::path::PathBuf>),
}

/// A native dialog owned by the Forge window, so Windows and macOS keep it in front of the
/// app and modal to it. Without an owner the dialog can open behind the window, which looks
/// exactly like a button that does nothing.
fn owned_dialog(frame: &eframe::Frame, start: Option<std::path::PathBuf>) -> rfd::FileDialog {
    let mut dialog = rfd::FileDialog::new().set_parent(frame);
    if let Some(start) = start
        && start.is_dir()
    {
        dialog = dialog.set_directory(start);
    }
    dialog
}

const SPEECH_MISSING: &str =
    "A part of Forge that listens and speaks is missing. Install Forge again to bring it back.";

#[derive(Clone, Copy, Debug)]
enum PickerKind {
    ProjectFolder,
    AttachFile,
    IndexDest,
    DataMoveDest,
    SkillFolder,
    SeoReport,
    BrainExport,
    VoiceFolder,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum PickerClick {
    OpenDialog,
    /// A dialog is already open: the click must still visibly do something, never nothing.
    FocusOpenDialog,
}

fn picker_click(dialog_open: bool) -> PickerClick {
    if dialog_open {
        PickerClick::FocusOpenDialog
    } else {
        PickerClick::OpenDialog
    }
}

/// Native pickers block; they run on a background thread and report through a channel. The
/// dialog is built on the UI thread so it can take the window as its owner.
fn spawn_picker(
    dialog: rfd::FileDialog,
    kind: PickerKind,
) -> std::sync::mpsc::Receiver<PickerResult> {
    let (tx, rx) = std::sync::mpsc::channel();
    tracing::info!(?kind, "native picker opening");
    let spawned = std::thread::Builder::new()
        .name("forge-picker".into())
        .spawn(move || {
            let picked = match kind {
                PickerKind::AttachFile => dialog.pick_file(),
                PickerKind::SeoReport | PickerKind::BrainExport => dialog.save_file(),
                _ => dialog.pick_folder(),
            };
            // rfd reports a failed dialog the same way as a cancel, so log both plainly.
            match &picked {
                Some(path) => tracing::info!(?kind, path = %path.display(), "native picker chose"),
                None => tracing::info!(?kind, "native picker closed without a choice"),
            }
            let result = match kind {
                PickerKind::ProjectFolder => PickerResult::Folder(picked),
                PickerKind::AttachFile => PickerResult::File(picked),
                PickerKind::IndexDest => PickerResult::IndexDest(picked),
                PickerKind::DataMoveDest => PickerResult::DataMoveDest(picked),
                PickerKind::SkillFolder => PickerResult::SkillFolder(picked),
                PickerKind::SeoReport => PickerResult::SeoReport(picked),
                PickerKind::BrainExport => PickerResult::BrainExport(picked),
                PickerKind::VoiceFolder => PickerResult::VoiceFolder(picked),
            };
            let _ = tx.send(result);
        });
    if let Err(error) = spawned {
        tracing::warn!(?kind, %error, "could not start the native picker thread");
    }
    rx
}

impl ForgeApp {
    fn take_seo_report(&mut self, ctx: &egui::Context) -> bool {
        let taken = forge_ui::seo::deep::take_report_save(ctx);
        let asked = taken.is_some();
        if asked {
            self.seo_report = taken;
        }
        asked
    }

    fn take_brain_export(&mut self, ctx: &egui::Context) -> bool {
        let taken = forge_ui::brain::take_export_save(ctx);
        let asked = taken.is_some();
        if asked {
            self.brain_export = taken;
        }
        asked
    }
}

impl ForgeApp {
    fn open_webviews(&mut self, frame: &eframe::Frame) {
        let Some(views) = &self.views else {
            return;
        };
        for (tab, message) in self.webviews.apply(frame, views.take()) {
            views.report_failure(tab, message);
        }
    }

    fn sync_webviews(&mut self, ui: &egui::Ui) {
        if self.views.is_none() {
            return;
        }
        let ctx = ui.ctx();
        let page = self.shell.browser_native_page();
        let covered = page.is_some_and(|page| forge_ui::browser::overlay_covers(ctx, page.rect));
        let press = ui.input(forge_ui::browser::pressed_at);
        self.webviews.sync(
            page.filter(|_| !covered).map(|page| (page.tab, page.rect)),
            ctx.pixels_per_point(),
            press,
        );
        let problem = self.webviews.problem();
        let state = (covered, problem.is_some());
        if state != self.native_state {
            ctx.request_repaint();
        }
        self.native_state = state;
        self.shell.set_browser_native_state(covered, problem);
    }
}

impl ForgeApp {
    fn sync_canvas_view(&mut self, ui: &egui::Ui, frame: &eframe::Frame) {
        let ctx = ui.ctx();
        let view = self.shell.canvas_native_view();
        let covered = view.is_some_and(|view| forge_ui::browser::menu_covers(ctx, view.rect));
        let press = ui.input(forge_ui::browser::pressed_at);
        let output = self.canvas.sync(canvas_view::Frame {
            window: frame,
            ctx,
            target: self.shell.canvas_target(),
            rect: view.map(|view| view.rect),
            covered,
            press,
            cmds: self.shell.take_canvas_cmds(),
        });
        let busy = !output.msgs.is_empty() || !output.changed.is_empty();
        for message in output.msgs {
            self.shell.canvas_message(message);
        }
        if !output.changed.is_empty() {
            self.shell.canvas_files_changed(&output.changed);
        }
        let problem = self.canvas.problem();
        let state = (covered, problem.is_some());
        if busy || state != self.canvas_state {
            ctx.request_repaint();
        }
        self.canvas_state = state;
        self.shell.set_canvas_native_state(covered, problem);
    }
}

impl eframe::App for ForgeApp {
    fn clear_color(&self, _visuals: &egui::Visuals) -> [f32; 4] {
        self.shell.theme().clear_color(self.srgb_target)
    }

    fn raw_input_hook(&mut self, _ctx: &egui::Context, raw: &mut egui::RawInput) {
        if let Some(gallery) = &mut self.gallery {
            gallery.raw_input(raw);
        }
        #[cfg(feature = "dev-ui-drive")]
        if let Some((_, pump)) = &mut self.ui_drive {
            pump.before_pass(_ctx, raw);
        }
    }

    fn output_hook(&mut self, _ctx: &egui::Context, _out: &mut egui::FullOutput) {
        if let Some(gallery) = &mut self.gallery {
            gallery.output(_ctx, _out);
        }
        #[cfg(feature = "dev-ui-drive")]
        if let Some((_, pump)) = &mut self.ui_drive {
            pump.after_pass(_ctx, _out, &self.shell.drive_context());
        }
    }

    fn logic(&mut self, ctx: &egui::Context, frame: &mut eframe::Frame) {
        if self.ending.swap(false, Ordering::SeqCst) {
            self.shell.end_now();
            ctx.send_viewport_cmd(egui::ViewportCommand::Close);
        }
        self.open_webviews(frame);
        if ctx.input(|input| input.viewport().visible()) == Some(false) {
            let (time, at) = self.shown;
            self.shell
                .hidden_pass(ctx, time + at.elapsed().as_secs_f64());
        }
    }

    fn ui(&mut self, ui: &mut egui::Ui, frame: &mut eframe::Frame) {
        frame.set_traffic_lights_position(ui.ctx(), egui::Rangef::new(0.0, 40.0), 9.0);
        if self.frames == 0 {
            // Dark native window theme (winit), set on the first frame. On macOS this keeps the
            // hidden title bar's traffic lights dark as well.
            ui.ctx()
                .send_viewport_cmd(egui::ViewportCommand::SetTheme(egui::SystemTheme::Dark));
            tracing::info!(
                startup_ms = self.started.elapsed().as_millis() as u64,
                "first frame: process start to first ui pass"
            );
        } else if self.frames == 1 {
            tracing::info!(
                startup_ms = self.started.elapsed().as_millis() as u64,
                "second frame: first frame has been presented"
            );
        }
        self.frames = self.frames.saturating_add(1);
        self.shown = (ui.input(|input| input.time), Instant::now());
        if let Some(gallery) = &mut self.gallery {
            gallery.ui(ui);
            return;
        }
        self.perf.begin(ui.ctx());
        if ui.ctx().input(|i| i.viewport().close_requested()) && !self.shell.ready_to_close() {
            ui.ctx()
                .send_viewport_cmd(egui::ViewportCommand::CancelClose);
        }
        self.shell.show(ui);
        self.sync_webviews(ui);
        self.sync_canvas_view(ui, frame);
        open_links::open_requested(ui.ctx());
        // Native pickers never run on the UI thread: kicks and results go through channels.
        let requests = [
            (
                self.shell.take_open_folder_click(),
                PickerKind::ProjectFolder,
            ),
            (self.shell.take_attach_click(), PickerKind::AttachFile),
            (self.shell.take_index_dest_click(), PickerKind::IndexDest),
            (
                forge_ui::settings::general::take_data_move_pick(ui.ctx()),
                PickerKind::DataMoveDest,
            ),
            (
                forge_ui::settings::skill_import::take_folder_pick(ui.ctx()),
                PickerKind::SkillFolder,
            ),
            (self.take_seo_report(ui.ctx()), PickerKind::SeoReport),
            (self.take_brain_export(ui.ctx()), PickerKind::BrainExport),
            (
                self.shell.take_voice_folder_click(),
                PickerKind::VoiceFolder,
            ),
        ];
        for (clicked, kind) in requests {
            if !clicked {
                continue;
            }
            if picker_click(self.picker.is_some()) == PickerClick::FocusOpenDialog {
                // One dialog at a time; it is modal to this window, so bring both forward.
                tracing::info!(?kind, "picker already open; focusing the window");
                ui.ctx().send_viewport_cmd(egui::ViewportCommand::Focus);
                continue;
            }
            let start = match kind {
                PickerKind::IndexDest => self.shell.index_picker_start(),
                PickerKind::ProjectFolder
                | PickerKind::AttachFile
                | PickerKind::DataMoveDest
                | PickerKind::SkillFolder
                | PickerKind::SeoReport
                | PickerKind::BrainExport
                | PickerKind::VoiceFolder => None,
            };
            let mut dialog = owned_dialog(frame, start);
            if matches!(kind, PickerKind::AttachFile) {
                dialog = dialog.add_filter("Images", &forge_core::attach::IMAGE_EXTENSIONS);
            }
            if matches!(kind, PickerKind::SeoReport)
                && let Some((name, _)) = &self.seo_report
            {
                dialog = dialog.set_file_name(name).add_filter("Web page", &["html"]);
            }
            if matches!(kind, PickerKind::BrainExport)
                && let Some((name, _)) = &self.brain_export
            {
                dialog = dialog.set_file_name(name).add_filter("Markdown", &["md"]);
            }
            self.picker = Some(spawn_picker(dialog, kind));
        }
        if let Some(rx) = &self.picker {
            match rx.try_recv() {
                Ok(PickerResult::Folder(Some(root))) => {
                    // open_project issues both the store-kv save and the daemon open
                    // through the port; the UI thread never touches SQLite.
                    self.shell.open_project(root.clone());
                    self.picker = None;
                    ui.ctx().request_repaint();
                }
                Ok(PickerResult::File(Some(path))) => {
                    self.shell.attach_file(path);
                    self.picker = None;
                    ui.ctx().request_repaint();
                }
                Ok(PickerResult::IndexDest(Some(dest))) => {
                    self.shell.set_index_dest(dest);
                    self.picker = None;
                    ui.ctx().request_repaint();
                }
                Ok(PickerResult::SeoReport(Some(path))) => {
                    if let Some((_, html)) = self.seo_report.take()
                        && let Err(error) = std::fs::write(&path, html)
                    {
                        self.shell.seo_report_failed(&error.to_string());
                    }
                    self.picker = None;
                    ui.ctx().request_repaint();
                }
                Ok(PickerResult::BrainExport(Some(path))) => {
                    if let Some((_, text)) = self.brain_export.take()
                        && let Err(error) = std::fs::write(&path, text)
                    {
                        self.shell.brain_export_failed(&error.to_string());
                    }
                    self.picker = None;
                    ui.ctx().request_repaint();
                }
                Ok(PickerResult::DataMoveDest(Some(dest))) => {
                    forge_ui::settings::general::set_data_move_dest(ui.ctx(), dest);
                    self.picker = None;
                    ui.ctx().request_repaint();
                }
                Ok(PickerResult::SkillFolder(Some(path))) => {
                    forge_ui::settings::skill_import::set_folder(ui.ctx(), path);
                    self.picker = None;
                    ui.ctx().request_repaint();
                }
                Ok(PickerResult::VoiceFolder(Some(folder))) => {
                    self.shell.set_voice_folder(folder);
                    self.picker = None;
                    ui.ctx().request_repaint();
                }
                Ok(PickerResult::Folder(None))
                | Ok(PickerResult::File(None))
                | Ok(PickerResult::IndexDest(None))
                | Ok(PickerResult::DataMoveDest(None))
                | Ok(PickerResult::SkillFolder(None))
                | Ok(PickerResult::SeoReport(None))
                | Ok(PickerResult::BrainExport(None))
                | Ok(PickerResult::VoiceFolder(None)) => {
                    self.picker = None;
                }
                Err(std::sync::mpsc::TryRecvError::Empty) => {
                    ui.ctx()
                        .request_repaint_after(std::time::Duration::from_millis(100));
                }
                Err(std::sync::mpsc::TryRecvError::Disconnected) => self.picker = None,
            }
        }
        if let Some(moving) = forge_ui::settings::general::take_data_move_start(ui.ctx()) {
            let started = if self.data_flag {
                Err(data_move::DATA_DIR_FLAG_REFUSAL.to_owned())
            } else {
                data_move::start(&moving.from, &moving.to).map_err(|err| format!("{err:#}"))
            };
            match started {
                Ok(()) => ui.ctx().send_viewport_cmd(egui::ViewportCommand::Close),
                Err(why) => forge_ui::settings::general::refuse_data_move(ui.ctx(), why),
            }
        }
        if let Some(driver) = &mut self.screenshot {
            // Screenshot mode only: render back to back so N frames cost N frames of work, not N
            // repaint intervals. Normal mode never repaints in a loop (idle CPU stays near 0).
            ui.ctx().request_repaint();
            driver.on_frame(ui.ctx());
        }
        let view = match self.shell.layout_mode() {
            forge_ui::ide::LayoutMode::Ide => "ide",
            _ => "agentic",
        };
        self.perf.end(ui.ctx(), view);
    }
}

fn log_adapter(cc: &eframe::CreationContext<'_>) {
    let Some(state) = &cc.wgpu_render_state else {
        tracing::warn!("no wgpu render state");
        return;
    };
    let info = state.adapter.get_info();
    tracing::info!(
        name = %info.name,
        backend = ?info.backend,
        device_type = ?info.device_type,
        driver = %info.driver,
        available = state.available_adapters.len(),
        surface_format = ?state.target_format,
        "wgpu adapter"
    );
    for other in &state.available_adapters {
        let other = other.get_info();
        tracing::debug!(
            name = %other.name,
            backend = ?other.backend,
            device_type = ?other.device_type,
            "wgpu adapter available"
        );
    }
}

/// The native GPU API of this OS. Asking wgpu for only this one skips probing Vulkan and GL
/// drivers at startup and avoids overlay layers hooking into Vulkan.
/// DX12 also has a software adapter (WARP), which GPU-less CI runners use.
#[cfg(windows)]
const DEFAULT_BACKENDS: eframe::wgpu::Backends = eframe::wgpu::Backends::DX12;
#[cfg(target_os = "macos")]
const DEFAULT_BACKENDS: eframe::wgpu::Backends = eframe::wgpu::Backends::METAL;
#[cfg(not(any(windows, target_os = "macos")))]
const DEFAULT_BACKENDS: eframe::wgpu::Backends =
    eframe::wgpu::Backends::PRIMARY.union(eframe::wgpu::Backends::GL);

/// The wgpu backends to ask for: the OS's native one, unless `WGPU_BACKEND` (passed in as
/// `override_`) names valid ones. An invalid or empty override logs a warning and falls back.
fn backends_for(override_: Option<&OsStr>) -> eframe::wgpu::Backends {
    let Some(raw) = override_ else {
        return DEFAULT_BACKENDS;
    };
    match raw
        .to_str()
        .map(eframe::wgpu::Backends::from_comma_list)
        .filter(|backends| !backends.is_empty())
    {
        Some(backends) => backends,
        None => {
            tracing::warn!(
                value = %raw.to_string_lossy(),
                "ignoring WGPU_BACKEND: no valid backend name; using the default for this OS"
            );
            DEFAULT_BACKENDS
        }
    }
}

const MAX_NON_SAMPLER_BINDINGS: u32 = 65_536;

const COLOUR_TEXT: &str = "FORGE_COLOUR_TEXT";

fn subpixel_features(wanted: bool, available: eframe::wgpu::Features) -> eframe::wgpu::Features {
    if cfg!(windows) && wanted {
        available & eframe::wgpu::Features::DUAL_SOURCE_BLENDING
    } else {
        eframe::wgpu::Features::empty()
    }
}

fn text_order(
    renderer_can: bool,
    smoothing: forge_paths::os::FontSmoothing,
) -> egui::epaint::text::SubpixelOrder {
    use egui::epaint::text::SubpixelOrder;
    use forge_paths::os::FontSmoothing;
    match smoothing {
        FontSmoothing::SubpixelRgb if renderer_can => SubpixelOrder::Rgb,
        FontSmoothing::SubpixelBgr if renderer_can => SubpixelOrder::Bgr,
        _ => SubpixelOrder::Off,
    }
}

fn choose_text_rendering(cc: &eframe::CreationContext<'_>) {
    let renderer_can = cc
        .wgpu_render_state
        .as_ref()
        .is_some_and(|state| state.renderer.read().subpixel_text());
    let order = text_order(renderer_can, forge_paths::os::font_smoothing());
    egui::epaint::text::set_subpixel_order(order);
    egui::epaint::text::set_stem_snapping(true);
    tracing::info!(?order, renderer_can, "text rendering");
}

#[cfg(windows)]
fn keep_drawing_inside_window(cc: &eframe::CreationContext<'_>) {
    use wry::raw_window_handle::{HasWindowHandle, RawWindowHandle};
    let Ok(handle) = cc.window_handle() else {
        tracing::warn!("no window handle: text may look soft while the window is not maximized");
        return;
    };
    if let RawWindowHandle::Win32(window) = handle.as_raw()
        && let Err(err) = forge_paths::os::keep_drawing_inside_window(window.hwnd.get())
    {
        tracing::warn!("text may look soft while the window is not maximized: {err}");
    }
}

#[cfg(not(windows))]
fn keep_drawing_inside_window(_cc: &eframe::CreationContext<'_>) {}

fn memory_lean(
    base: eframe::wgpu::DeviceDescriptor<'static>,
) -> eframe::wgpu::DeviceDescriptor<'static> {
    let required_limits = eframe::wgpu::Limits {
        max_non_sampler_bindings: MAX_NON_SAMPLER_BINDINGS
            .min(base.required_limits.max_non_sampler_bindings),
        ..base.required_limits.clone()
    };
    eframe::wgpu::DeviceDescriptor {
        memory_hints: eframe::wgpu::MemoryHints::MemoryUsage,
        required_limits,
        ..base
    }
}

#[cfg(windows)]
fn adapter_try_order(adapters: &[eframe::wgpu::hal::dx12::AdapterSummary]) -> Vec<usize> {
    let mut order: Vec<usize> = (0..adapters.len()).collect();
    order.sort_by_key(|&index| {
        let adapter = &adapters[index];
        (
            adapter.software,
            adapter.preference_rank,
            std::cmp::Reverse(adapter.dedicated_video_memory),
            index,
        )
    });
    order
}

fn wgpu_configuration_for(backends: Option<&OsStr>) -> eframe::egui_wgpu::WgpuConfiguration {
    #[cfg(windows)]
    eframe::wgpu::hal::dx12::set_expose_order(adapter_try_order);
    let mut config = eframe::egui_wgpu::WgpuConfiguration::default();
    if let eframe::egui_wgpu::WgpuSetup::CreateNew(setup) = &mut config.wgpu_setup {
        setup.instance_descriptor.backends = backends_for(backends);
        setup
            .instance_descriptor
            .flags
            .remove(eframe::wgpu::InstanceFlags::VALIDATION_INDIRECT_CALL);
        let egui_default = std::sync::Arc::clone(&setup.device_descriptor);
        let colour_text = std::env::var_os(COLOUR_TEXT).is_some_and(|value| value == "1");
        setup.device_descriptor = std::sync::Arc::new(move |adapter| {
            let mut descriptor = memory_lean(egui_default(adapter));
            descriptor.required_features |= subpixel_features(colour_text, adapter.features());
            descriptor
        });
    }
    config
}

fn wgpu_configuration() -> eframe::egui_wgpu::WgpuConfiguration {
    wgpu_configuration_for(std::env::var_os("WGPU_BACKEND").as_deref())
}

fn native_options(
    viewport: egui::ViewportBuilder,
    wgpu_options: eframe::egui_wgpu::WgpuConfiguration,
) -> eframe::NativeOptions {
    eframe::NativeOptions {
        viewport,
        wgpu_options,
        multisampling: 0,
        depth_buffer: 0,
        stencil_buffer: 0,
        ..Default::default()
    }
}

/// Exit code of the process: 2 when the screenshot failed or the watchdog fired, else 0.
fn exit_code(status: Option<&ScreenshotStatus>) -> ExitCode {
    if status.is_some_and(ScreenshotStatus::is_failed) {
        ExitCode::from(2)
    } else {
        ExitCode::SUCCESS
    }
}

fn main() -> ExitCode {
    match run() {
        Ok(code) => code,
        Err(err) => {
            eprintln!("forge: {err:#}");
            ExitCode::FAILURE
        }
    }
}

const OFF_SCREEN: [f32; 2] = [-20_000.0, -20_000.0];

fn viewport_builder(screenshot_run: bool) -> egui::ViewportBuilder {
    let smallest = if screenshot_run {
        [640.0, 480.0]
    } else {
        [960.0, 600.0]
    };
    let viewport = egui::ViewportBuilder::default()
        .with_title("Forge")
        // Windows is fully frameless. macOS keeps a hidden native title bar so its traffic
        // lights still exist; our bar leaves the left padding for them.
        .with_decorations(cfg!(target_os = "macos"))
        .with_visible(!screenshot_run)
        .with_inner_size([1440.0, 900.0])
        .with_min_inner_size(smallest);
    let viewport = if screenshot_run {
        viewport
            .with_position(OFF_SCREEN)
            .with_active(false)
            .with_taskbar(false)
    } else {
        viewport
    };
    // The name the desktop entry carries, so docks and task switchers show Forge's icon.
    #[cfg(target_os = "linux")]
    let viewport = viewport.with_app_id("forge");
    #[cfg(target_os = "macos")]
    let viewport = viewport
        .with_fullsize_content_view(true)
        .with_titlebar_shown(false)
        .with_title_shown(false);
    viewport
}

fn speech_program() -> Result<std::path::PathBuf, String> {
    let name = format!("forge-speech{}", std::env::consts::EXE_SUFFIX);
    std::env::current_exe()
        .ok()
        .and_then(|exe| Some(exe.parent()?.join(name)))
        .filter(|program| program.is_file())
        .ok_or_else(|| SPEECH_MISSING.to_owned())
}

/// Everything `main` does. The log guard lives in here, so it is dropped (and the log file
/// flushed) before the process exit code is returned.
fn run() -> anyhow::Result<ExitCode> {
    let started = Instant::now();
    let cli = match Cli::try_parse() {
        Ok(cli) => cli,
        Err(err) => {
            // --help, --version and parse errors print; the GUI exe has no console of its own.
            forge_paths::os::attach_parent_console_for_cli();
            err.exit()
        }
    };
    let level: LevelFilter = cli
        .log_level
        .parse()
        .map_err(|_| anyhow::anyhow!("invalid --log-level {:?}", cli.log_level))?;
    if let Some(command) = &cli.command {
        return run_command(&cli, command, level);
    }
    let mut wgpu_options = wgpu_configuration();
    gpu_start::start(&mut wgpu_options);
    // A screenshot run never asks questions and never starts the daemon: only `--data-dir`.
    let screenshot_run = cli.screenshot.is_some() || cli.gallery.is_some();
    let data = if screenshot_run {
        cli.data_dir
            .as_deref()
            .map(DataDir::from_flag)
            .transpose()
            .context("invalid --data-dir")?
    } else {
        Some(data_folder::resolve_for_ui(cli.data_dir.as_deref())?)
    };
    let _log = logging::init(data.as_ref(), level, "forge")?;
    let _ = backends_for(std::env::var_os("WGPU_BACKEND").as_deref());
    if let (Some(data), false) = (&data, screenshot_run) {
        crash::install(data, "window");
    }
    // Connect to (or start) the daemon in the background; the first frame never waits for it.
    let _link = match (&data, screenshot_run) {
        (Some(data), false) => match std::env::current_exe() {
            Ok(exe) => Some(daemon_link::start_link(data, exe)),
            Err(err) => {
                tracing::warn!("no daemon link: cannot find forge.exe: {err}");
                None
            }
        },
        _ => None,
    };
    let mut agent_link = match (&data, screenshot_run) {
        (Some(data), false) => Some(agent_link::AgentLink::connect(data)),
        _ => None,
    };
    let mut browser_link = match (&data, screenshot_run) {
        (Some(data), false) => Some(browser_link::BrowserLink::connect(data)),
        _ => None,
    };

    let mut viewport = viewport_builder(screenshot_run);
    match window_icon() {
        Ok(icon) => viewport = viewport.with_icon(icon),
        Err(err) => tracing::warn!("starting without a window icon: {err:#}"),
    }
    let options = native_options(viewport, wgpu_options);
    #[cfg(target_os = "linux")]
    let options = linux::prefer_x11(options);
    #[cfg(target_os = "linux")]
    if let Some(data) = &data {
        linux::client::set_data_dir(data);
    }

    let frames = cli.effective_exit_after_frames();
    let screenshot = cli
        .screenshot
        .zip(frames)
        .map(|(path, frames)| ScreenshotDriver::new(path, frames));
    let gallery = cli.gallery.as_deref().map(|dir| {
        let work = gallery::work_dir(data.as_ref().map(DataDir::root), dir);
        gallery::Gallery::new(
            dir.to_path_buf(),
            work,
            cli.gallery_scale,
            cli.gallery_only.as_deref(),
        )
    });
    let status = screenshot
        .as_ref()
        .map(ScreenshotDriver::status)
        .or_else(|| gallery.as_ref().map(gallery::Gallery::status));
    tracing::debug!(
        ms = started.elapsed().as_millis() as u64,
        "opening the window"
    );
    let exit_data = data.clone();
    let signal_data = data.clone();
    let voice_data = data.clone();
    let background = cli.background;
    let data_flag = cli.data_dir.is_some();
    let mut screenshot = screenshot;
    let mut gallery = gallery;

    eframe::run_native(
        "Forge",
        options,
        Box::new(move |cc| {
            tracing::info!(
                ms = started.elapsed().as_millis() as u64,
                "window and GPU ready"
            );
            log_adapter(cc);
            choose_text_rendering(cc);
            if !screenshot_run {
                keep_drawing_inside_window(cc);
            }
            if background {
                cc.egui_ctx
                    .send_viewport_cmd(egui::ViewportCommand::Minimized(true));
            }
            // Screenshot runs use the sample session, except FORGE_SHOT_EMPTY=1 which captures
            // the no-project empty state. Neither ever starts the daemon or shows a window.
            let empty_shot = screenshot_run && std::env::var_os("FORGE_SHOT_EMPTY").is_some();
            let mut shell = if screenshot_run && !empty_shot {
                Shell::new_sample(&cc.egui_ctx)
            } else {
                Shell::new(&cc.egui_ctx)
            };
            if screenshot_run && std::env::var_os("FORGE_SHOT_IDE").is_some() {
                shell.set_layout_mode(forge_ui::ide::LayoutMode::Ide);
            }
            if screenshot_run && std::env::var_os("FORGE_SHOT_HEADS_DIFF").is_some() {
                shell.open_sample_heads_diff();
            }
            if screenshot_run && std::env::var_os("FORGE_SHOT_APPROVALS").is_some() {
                shell.open_sample_approvals();
            }
            if screenshot_run && std::env::var_os("FORGE_SHOT_INDEX").is_some() {
                shell.open_sample_index_popup();
            }
            if screenshot_run && let Some(query) = std::env::var_os("FORGE_SHOT_PALETTE") {
                shell.set_layout_mode(forge_ui::ide::LayoutMode::Ide);
                shell.open_sample_palette(&query.to_string_lossy());
            }
            if screenshot_run && std::env::var_os("FORGE_SHOT_SCM").is_some() {
                shell.set_layout_mode(forge_ui::ide::LayoutMode::Ide);
                shell.show_source_control();
            }
            if screenshot_run && std::env::var_os("FORGE_SHOT_BROWSER").is_some() {
                shell.open_sample_browser();
                shell.set_browser_port(Box::new(forge_ui::browser::FakeBrowserPort::sample()));
            }
            if screenshot_run && std::env::var_os("FORGE_SHOT_SEO").is_some() {
                shell.open_sample_seo();
            }
            if screenshot_run && std::env::var_os("FORGE_SHOT_AUTOMATIONS").is_some() {
                shell.open_sample_automations();
            }
            if screenshot_run && std::env::var_os("FORGE_SHOT_UPDATES").is_some() {
                shell.open_sample_updates();
            }
            if let Some(link) = agent_link.take() {
                link.set_repaint_context(cc.egui_ctx.clone());
                shell.set_port(Box::new(link));
            }
            let mut views = None;
            if let Some(link) = browser_link.take() {
                link.set_repaint_context(cc.egui_ctx.clone());
                views = Some(link.view_channel());
                shell.set_browser_port(Box::new(link));
            }
            if !screenshot_run
                && let Some(folder) = voice_data.as_ref().and_then(|data| data.tmp_dir().ok())
            {
                let audible = forge_daemon::ui_wire::env_value().is_none();
                let window = cc.egui_ctx.clone();
                shell.set_speaker_maker(Box::new(move || {
                    let open = if audible {
                        forge_voice::system
                    } else {
                        forge_voice::system_muted
                    };
                    open(
                        folder,
                        std::sync::Arc::new(move || window.request_repaint()),
                    )
                }));
                let window = cc.egui_ctx.clone();
                shell.set_talk_maker(Box::new(move |models, microphone| {
                    let window = window.clone();
                    Ok(forge_voice::helper::human(
                        speech_program()?,
                        models.to_owned(),
                        microphone,
                        audible,
                        std::sync::Arc::new(move || window.request_repaint()),
                    ))
                }));
            }
            tracing::info!(ms = started.elapsed().as_millis() as u64, "shell created");
            if let Some(gallery) = &gallery {
                gallery.attach(&cc.egui_ctx);
            }
            if let Some(driver) = &screenshot {
                driver.attach(&cc.egui_ctx);
            }
            let ending = Arc::new(AtomicBool::new(false));
            if let (Some(data), false) = (&signal_data, screenshot_run) {
                let ending = Arc::clone(&ending);
                let window = cc.egui_ctx.clone();
                end_on_signal(data.clone(), "window", move || {
                    ending.store(true, Ordering::SeqCst);
                    window.request_repaint();
                });
                #[cfg(target_os = "linux")]
                {
                    let data = data.clone();
                    linux::on_display_lost(move || {
                        tracing::info!("the display server went away");
                        crash::clean_exit(&data, "window");
                    });
                }
            }
            Ok(Box::new(ForgeApp {
                shell,
                ending,
                started,
                frames: 0,
                shown: (0.0, started),
                screenshot: screenshot.take(),
                gallery: gallery.take(),
                picker: None,
                seo_report: None,
                brain_export: None,
                perf: perf::PerfMeter::default(),
                webviews: webviews::WebViews::default(),
                canvas: canvas_view::CanvasHost::default(),
                canvas_state: (false, false),
                views,
                native_state: (false, false),
                srgb_target: cc
                    .wgpu_render_state
                    .as_ref()
                    .is_some_and(|state| state.target_format.is_srgb()),
                data_flag,
                #[cfg(feature = "dev-ui-drive")]
                ui_drive: match (&data, screenshot_run, forge_daemon::ui_wire::env_value()) {
                    (Some(data), false, Some(_)) => Some(ui_link::start(data, cc.egui_ctx.clone())),
                    _ => None,
                },
            }))
        }),
    )
    .map_err(|err| {
        tracing::error!("window failed: {err}");
        anyhow::anyhow!("window failed: {err}")
    })?;

    if let (Some(data), false) = (&exit_data, screenshot_run) {
        crash::clean_exit(data, "window");
    }
    if status.as_ref().is_some_and(ScreenshotStatus::is_timed_out) {
        tracing::error!("exiting with code 2: the screenshot watchdog fired");
    }
    Ok(exit_code(status.as_ref()))
}

/// The data folder for a headless command: `--data-dir`, the saved pointer, or the default.
fn headless_data(cli: &Cli) -> anyhow::Result<DataDir> {
    let exe = forge_paths::resolve::exe_dir().context("cannot find the folder of forge.exe")?;
    forge_paths::resolve::resolve(cli.data_dir.as_deref(), &exe)
        .context("cannot resolve the data folder")
        .map(|found| found.dir)
}

fn data_folder_exists(cli: &Cli) -> anyhow::Result<bool> {
    if let Some(flag) = cli.data_dir.as_deref() {
        return Ok(flag.is_dir());
    }
    let exe = forge_paths::resolve::exe_dir().context("cannot find the folder of forge.exe")?;
    if forge_paths::resolve::resolve_explicit(None, &exe)
        .context("cannot read the data folder pointer")?
        .is_some()
    {
        return Ok(true);
    }
    Ok(forge_paths::resolve::default_data_dir()
        .context("cannot find the default data folder")?
        .is_dir())
}

/// `forge daemon|doctor|ping`: no window, no questions. Everything except the daemon itself
/// prints to the parent console.
fn run_command(cli: &Cli, command: &Command, level: LevelFilter) -> anyhow::Result<ExitCode> {
    match command {
        #[cfg(target_os = "linux")]
        Command::WebHost => {
            linux::host::run();
            Ok(ExitCode::SUCCESS)
        }
        #[cfg(target_os = "linux")]
        Command::WebDialog { request } => {
            let request = serde_json::from_str(request).context("unreadable dialog request")?;
            match linux::host::dialog(request) {
                Ok(chosen) => {
                    println!("{}", chosen.unwrap_or_default());
                    Ok(ExitCode::SUCCESS)
                }
                Err(library) => {
                    println!("{}", linux::missing_message(&library));
                    Ok(ExitCode::FAILURE)
                }
            }
        }
        Command::Daemon { stop: false } => {
            // The daemon never attaches to a console: closing a terminal must not kill it.
            let data = headless_data(cli)?;
            let path_from_shell = forge_paths::os::adopt_login_shell_path();
            let _log = logging::init(Some(&data), level, "daemon")?;
            tracing::debug!(path_from_shell, "search path ready");
            crash::install(&data, "daemon");
            let stopping = data.clone();
            end_on_signal(data.clone(), "daemon", move || {
                if let Err(error) = daemon_link::stop_daemon(&stopping) {
                    tracing::warn!(%error, "the daemon did not stop when asked to end");
                }
            });
            let code = daemon_link::run_daemon(&data);
            crash::clean_exit(&data, "daemon");
            code
        }
        Command::Daemon { stop: true } => {
            forge_paths::os::attach_parent_console_for_cli();
            let _log = logging::init(None, level, "forge")?;
            if !data_folder_exists(cli)? {
                println!("no daemon is running");
                return Ok(ExitCode::SUCCESS);
            }
            daemon_link::stop_daemon(&headless_data(cli)?)
        }
        Command::Doctor { json } => {
            if cli.out.is_none() {
                forge_paths::os::attach_parent_console_for_cli();
            }
            let _log = logging::init(None, level, "forge")?;
            doctor::run_doctor(cli.data_dir.as_deref(), *json)
        }
        Command::Ping { spawn, publish } => {
            forge_paths::os::attach_parent_console_for_cli();
            let _log = logging::init(None, level, "forge")?;
            daemon_link::ping_main(&headless_data(cli)?, *spawn, publish.clone())
        }
        Command::Index { command } => {
            forge_paths::os::attach_parent_console_for_cli();
            let _log = logging::init(None, level, "forge")?;
            index_cli::run_index(&headless_data(cli)?, command)
        }
        Command::McpServe {
            cap,
            tool_groups,
            max_wait_s,
        } => {
            // Never attach here: stdout is the MCP transport and this process belongs to
            // the engine's hidden process tree.
            let data = headless_data(cli)?;
            let _log = logging::init(Some(&data), level, "mcp-serve")?;
            let scope = mcp_serve::parse_tool_groups(tool_groups)?;
            crash::install(&data, "mcp-serve");
            end_on_signal(data.clone(), "mcp-serve", || std::process::exit(0));
            let code = mcp_serve::run_mcp_serve(&data, cap, scope, *max_wait_s);
            crash::clean_exit(&data, "mcp-serve");
            code
        }
        Command::McpProxy { cap, server } => {
            let data = headless_data(cli)?;
            let _log = logging::init(Some(&data), level, "mcp-proxy")?;
            crash::install(&data, "mcp-proxy");
            end_on_signal(data.clone(), "mcp-proxy", || std::process::exit(0));
            let code = mcp_proxy::run_mcp_proxy(&data, cap, server);
            crash::clean_exit(&data, "mcp-proxy");
            code
        }
        Command::MoveData { from, to, after } => {
            let _log = logging::init(None, level, "move")?;
            data_move::run(from, to, *after)
        }
    }
}
