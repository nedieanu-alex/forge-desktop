//! What Linux needs beyond the shared code. Forge links neither GTK nor WebKitGTK: a second
//! process of this program (`forge web-host`) loads them when a web pane or a dialog is first
//! wanted, so Forge starts on a computer without them.

use std::sync::OnceLock;

pub mod canvas;
pub mod client;
pub mod dialog;
mod ffi;
pub mod host;
pub mod pages;
pub mod wire;

/// The web panes are X child windows, so the window itself is an X window too whenever there is
/// an X server, which on a Wayland desktop is XWayland. Without one Forge starts on Wayland.
pub fn prefer_x11(mut options: eframe::NativeOptions) -> eframe::NativeOptions {
    if std::env::var_os("DISPLAY").is_some_and(|display| !display.is_empty()) {
        options.event_loop_builder = Some(Box::new(|builder| {
            use winit::platform::x11::EventLoopBuilderExtX11 as _;
            builder.with_x11();
        }));
    }
    options
}

static DISPLAY_LOST: OnceLock<Box<dyn Fn() + Send + Sync>> = OnceLock::new();

/// `end` runs when the connection to the X server breaks, just before Xlib ends the process.
#[allow(unsafe_code)]
pub fn on_display_lost(end: impl Fn() + Send + Sync + 'static) {
    if DISPLAY_LOST.set(Box::new(end)).is_err() {
        return;
    }
    let x = match ffi::Library::open(&["libX11.so.6"]).and_then(ffi::Xlib::load) {
        Ok(x) => x,
        Err(library) => {
            tracing::debug!(%library, "a lost display is not watched");
            return;
        }
    };
    // SAFETY: the handler has Xlib's signature and lives as long as the program.
    unsafe {
        (x.XSetIOErrorHandler)(display_lost);
    }
}

#[allow(unsafe_code)]
unsafe extern "C" fn display_lost(_display: *mut std::ffi::c_void) -> std::ffi::c_int {
    if let Some(end) = DISPLAY_LOST.get() {
        end();
    }
    0
}

/// What to tell a person whose computer lacks a library the web panes or dialogs load.
pub fn missing_message(library: &str) -> String {
    format!(
        "This needs WebKitGTK and GTK 3, and {library} is not on this computer. Install them \
         (Ubuntu, Debian, Mint: sudo apt install libwebkit2gtk-4.1-0; Fedora: sudo dnf install \
         webkit2gtk4.1; Arch: sudo pacman -S webkit2gtk-4.1), then start Forge again."
    )
}

pub const NO_X_SERVER: &str = "The built-in web panes need an X server. On a Wayland desktop, install \
     XWayland (the package is usually named xwayland), then start Forge again.";
