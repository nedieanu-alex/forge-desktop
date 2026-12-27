//! `forge web-host`: owns every WebKitGTK view and puts each inside the Forge window as a child
//! X window. It runs GTK's loop on its main thread; the window talks to it over stdin and stdout.

#![allow(unsafe_code)]

use std::cell::RefCell;
use std::collections::{BTreeMap, HashMap, VecDeque};
use std::ffi::{CStr, CString, c_char, c_int, c_uint, c_ulong};
use std::io::{BufRead as _, Write as _};
use std::path::{Path, PathBuf};
use std::ptr::{null, null_mut};
use std::sync::{Mutex, OnceLock, PoisonError};
use std::time::Instant;

use forge_browser::bridge::{
    History, LOG_HANDLER, LOG_RECORD_MAX, LOG_SCRIPT, PAGE_SCRIPT, PageEvent, RecordLimit, World,
    url_allowed,
};
use serde_json::Value;

use super::ffi::{Callback, GError, Gtk, Library, Ptr, Str, Web, Xlib};
use super::wire::{Ask, Call, Kind, Open, Place, Tell};
use crate::canvas_view;

const GTK_LIBRARIES: &[&str] = &["libgtk-3.so.0"];
const WEB_LIBRARIES: &[&str] = &["libwebkit2gtk-4.1.so.0", "libwebkit2gtk-4.0.so.37"];
const X_LIBRARIES: &[&str] = &["libX11.so.6"];
const FORGE_WORLD: &CStr = c"forge";
const IPC_SCRIPT: &str =
    "window.ipc={postMessage:(m)=>window.webkit.messageHandlers.ipc.postMessage(m)};";
const POLICY_STOPPED: c_int = 102;
const CANCELLED: c_int = 302;

struct Api {
    gtk: Gtk,
    web: Web,
    x: Xlib,
}

static API: OnceLock<Api> = OnceLock::new();
static INBOX: Mutex<VecDeque<Option<Ask>>> = Mutex::new(VecDeque::new());

struct View {
    name: String,
    kind: Kind,
    profile: PathBuf,
    window: Ptr,
    web: Ptr,
    xid: c_ulong,
    parent: c_ulong,
    loading: Option<u64>,
    records: RecordLimit,
}

#[derive(Default)]
struct State {
    views: BTreeMap<usize, View>,
    next: usize,
    contexts: HashMap<(PathBuf, bool), Ptr>,
    root: Option<PathBuf>,
}

thread_local! {
    static STATE: RefCell<State> = RefCell::new(State::default());
}

fn api() -> &'static Api {
    // Set before any callback can run; every caller is behind `run`.
    match API.get() {
        Some(api) => api,
        None => std::process::abort(),
    }
}

/// Never hold this borrow across a GTK call: many of them call back into this file at once.
fn with<T>(work: impl FnOnce(&mut State) -> T) -> T {
    STATE.with_borrow_mut(work)
}

fn tell(message: &Tell) {
    let Ok(line) = serde_json::to_string(message) else {
        return;
    };
    let mut out = std::io::stdout().lock();
    if writeln!(out, "{line}").and_then(|()| out.flush()).is_err() {
        std::process::exit(0);
    }
}

fn reply(id: u64, result: Result<Value, String>) {
    if id != 0 {
        tell(&Tell::Reply { id, result });
    }
}

fn c(text: &str) -> CString {
    CString::new(text.replace('\0', "")).unwrap_or_default()
}

/// # Safety
/// `text` is null or a NUL-terminated string that lives through this call.
unsafe fn owned(text: Str) -> String {
    if text.is_null() {
        String::new()
    } else {
        // SAFETY: per the contract above.
        unsafe { CStr::from_ptr(text) }
            .to_string_lossy()
            .into_owned()
    }
}

/// # Safety
/// `text` is null or a string GLib allocated for the caller, who gives it up here.
unsafe fn taken(text: *mut c_char) -> Option<String> {
    if text.is_null() {
        return None;
    }
    // SAFETY: per the contract above.
    let copy = unsafe { owned(text) };
    // SAFETY: freed once, with the allocator that made it.
    unsafe { (api().gtk.g_free)(text.cast()) };
    Some(copy)
}

/// # Safety
/// `error` is null or a `GError` handed to the caller, who gives it up here.
unsafe fn error_of(error: *mut GError) -> Option<(c_int, String)> {
    if error.is_null() {
        return None;
    }
    // SAFETY: per the contract above; read before it is freed.
    let found = unsafe { ((*error).code, owned((*error).message)) };
    // SAFETY: freed once.
    unsafe { (api().gtk.g_error_free)(error) };
    Some(found)
}

/// # Safety
/// `handler` has the C signature of the signal `name` of `object`.
unsafe fn connect(object: Ptr, name: &CStr, handler: *const (), slot: usize) {
    // SAFETY: the pointer is only ever called by GObject with the signal's own signature.
    let handler = unsafe { std::mem::transmute::<*const (), Callback>(handler) };
    // SAFETY: a live object; the data is a plain number, so there is nothing to free.
    unsafe {
        (api().gtk.g_signal_connect_data)(
            object,
            name.as_ptr(),
            handler,
            slot as Ptr,
            null_mut(),
            0,
        );
    }
}

fn web_of(slot: usize) -> Option<Ptr> {
    with(|state| state.views.get(&slot).map(|view| view.web))
}

fn slot_of(name: &str) -> Option<usize> {
    with(|state| {
        state
            .views
            .iter()
            .find(|(_, view)| view.name == name)
            .map(|(slot, _)| *slot)
    })
}

fn emit(slot: usize, event: PageEvent) {
    let found = with(|state| {
        state
            .views
            .get(&slot)
            .filter(|view| view.kind == Kind::Page)
            .map(|view| (view.name.clone(), view.profile.clone()))
    });
    if let Some((view, profile)) = found {
        tell(&Tell::Page {
            view,
            profile,
            event,
        });
    }
}

fn url_of(web: Ptr) -> String {
    // SAFETY: a live view; the string is copied at once.
    unsafe { owned((api().web.webkit_web_view_get_uri)(web)) }
}

fn title_of(web: Ptr) -> String {
    // SAFETY: a live view; the string is copied at once.
    unsafe { owned((api().web.webkit_web_view_get_title)(web)) }
}

fn info(slot: usize) {
    if let Some(web) = web_of(slot) {
        emit(
            slot,
            PageEvent::Info {
                url: url_of(web),
                title: title_of(web),
            },
        );
    }
}

unsafe extern "C" fn title_or_url_changed(_object: Ptr, _spec: Ptr, data: Ptr) {
    info(data as usize);
}

fn settle(slot: usize, outcome: Result<(), String>) {
    let waiting = with(|state| {
        state
            .views
            .get_mut(&slot)
            .and_then(|view| view.loading.take())
    });
    if let Some(id) = waiting {
        reply(id, outcome.map(|()| Value::Null));
    }
}

unsafe extern "C" fn load_changed(web: Ptr, event: c_int, data: Ptr) {
    let slot = data as usize;
    match event {
        0 => emit(slot, PageEvent::Started { url: url_of(web) }),
        2 => {
            emit(slot, PageEvent::Committed { url: url_of(web) });
            settle(slot, Ok(()));
        }
        3 => {
            settle(slot, Ok(()));
            emit(slot, PageEvent::Loaded);
            info(slot);
        }
        _ => {}
    }
}

unsafe extern "C" fn load_failed(
    _web: Ptr,
    _event: c_int,
    _uri: Str,
    error: *const GError,
    data: Ptr,
) -> c_int {
    let slot = data as usize;
    // SAFETY: GTK lends the error for the length of the signal.
    let (code, message) = match unsafe { error.as_ref() } {
        // SAFETY: its message is a NUL-terminated string.
        Some(error) => (error.code, unsafe { owned(error.message) }),
        None => (0, "the page could not be opened".to_owned()),
    };
    if code == CANCELLED {
        settle(slot, Err("the page was replaced before it opened".into()));
        return 0;
    }
    let message = if code == POLICY_STOPPED {
        "the address is a download or a file Forge's browser does not open".to_owned()
    } else {
        message
    };
    settle(slot, Err(message.clone()));
    emit(slot, PageEvent::Failed { error: message });
    info(slot);
    0
}

unsafe extern "C" fn crashed(_web: Ptr, _reason: c_int, data: Ptr) {
    let slot = data as usize;
    emit(slot, PageEvent::Crashed);
    settle(slot, Err("the page stopped working".into()));
}

fn may_open(kind: Kind, url: &str) -> bool {
    match kind {
        Kind::Canvas => {
            canvas_view::navigation_allowed(url) || url == "about:blank" || url == "about:srcdoc"
        }
        Kind::Page => {
            url_allowed(url)
                || url.starts_with("blob:")
                || url.starts_with("data:")
                || url == "about:srcdoc"
        }
    }
}

unsafe extern "C" fn decide(web: Ptr, decision: Ptr, kind: c_int, data: Ptr) -> c_int {
    let slot = data as usize;
    let Some(view_kind) = with(|state| state.views.get(&slot).map(|view| view.kind)) else {
        return 0;
    };
    let w = &api().web;
    let allowed = match kind {
        // SAFETY: a navigation decision holds an action, its request and its address.
        0 => unsafe {
            let action = (w.webkit_navigation_policy_decision_get_navigation_action)(decision);
            let request = (w.webkit_navigation_action_get_request)(action);
            may_open(view_kind, &owned((w.webkit_uri_request_get_uri)(request)))
        },
        // A new window: `create` reports it; nothing opens here.
        1 => return 0,
        2 => {
            // SAFETY: a response decision holds a response with its address, status and headers.
            let (url, status, attachment, readable) = unsafe {
                let response = (w.webkit_response_policy_decision_get_response)(decision);
                let headers = (w.webkit_uri_response_get_http_headers)(response);
                let disposition = if headers.is_null() {
                    String::new()
                } else {
                    owned((w.soup_message_headers_get_one)(
                        headers,
                        c"Content-Disposition".as_ptr(),
                    ))
                };
                (
                    owned((w.webkit_uri_response_get_uri)(response)),
                    (w.webkit_uri_response_get_status_code)(response),
                    disposition
                        .trim_start()
                        .to_ascii_lowercase()
                        .starts_with("attachment"),
                    (w.webkit_response_policy_decision_is_mime_type_supported)(decision) != 0,
                )
            };
            if status != 0 && url == url_of(web) {
                emit(
                    slot,
                    PageEvent::Status {
                        url,
                        status: u16::try_from(status).unwrap_or(0),
                    },
                );
            }
            readable && !attachment
        }
        _ => return 0,
    };
    // SAFETY: the decision is live for this signal and answered once.
    unsafe {
        if allowed {
            (w.webkit_policy_decision_use)(decision);
        } else {
            (w.webkit_policy_decision_ignore)(decision);
        }
    }
    1
}

unsafe extern "C" fn popup(_web: Ptr, action: Ptr, data: Ptr) -> Ptr {
    let w = &api().web;
    // SAFETY: the action is live for this signal.
    let url = unsafe {
        let request = (w.webkit_navigation_action_get_request)(action);
        owned((w.webkit_uri_request_get_uri)(request))
    };
    emit(data as usize, PageEvent::Popup { url });
    null_mut()
}

unsafe extern "C" fn dialog_opened(_web: Ptr, dialog: Ptr, data: Ptr) -> c_int {
    // SAFETY: the dialog is live for this signal.
    let message = unsafe { owned((api().web.webkit_script_dialog_get_message)(dialog)) };
    emit(
        data as usize,
        PageEvent::Dialog {
            message: message.chars().take(500).collect(),
        },
    );
    1
}

unsafe extern "C" fn choose_file(_web: Ptr, request: Ptr, data: Ptr) -> c_int {
    emit(data as usize, PageEvent::FileChooser);
    // SAFETY: the request is live for this signal and answered once.
    unsafe { (api().web.webkit_file_chooser_request_cancel)(request) };
    1
}

unsafe extern "C" fn permission(_web: Ptr, request: Ptr, _data: Ptr) -> c_int {
    // SAFETY: the request is live for this signal and answered once.
    unsafe { (api().web.webkit_permission_request_deny)(request) };
    1
}

unsafe extern "C" fn download(_context: Ptr, download: Ptr, _data: Ptr) {
    // SAFETY: the download is live for this signal.
    unsafe { (api().web.webkit_download_cancel)(download) };
}

/// The string a page posted to a message handler.
///
/// # Safety
/// `result` is the live `WebKitJavascriptResult` of a `script-message-received` signal.
unsafe fn posted(result: Ptr) -> Option<String> {
    let w = &api().web;
    // SAFETY: per the contract above; the value belongs to the result.
    unsafe {
        let value = (w.webkit_javascript_result_get_js_value)(result);
        if (w.jsc_value_is_string)(value) == 0 {
            return None;
        }
        taken((w.jsc_value_to_string)(value))
    }
}

unsafe extern "C" fn logged(_manager: Ptr, result: Ptr, data: Ptr) {
    let slot = data as usize;
    // SAFETY: the signal's own result.
    let Some(record) = (unsafe { posted(result) }) else {
        return;
    };
    let admitted = record.len() <= LOG_RECORD_MAX
        && with(|state| {
            state
                .views
                .get_mut(&slot)
                .is_some_and(|view| view.records.admit(Instant::now()))
        });
    if admitted {
        emit(slot, PageEvent::Log { record });
    }
}

unsafe extern "C" fn canvas_said(_manager: Ptr, result: Ptr, data: Ptr) {
    let Some(web) = web_of(data as usize) else {
        return;
    };
    // SAFETY: the signal's own result.
    if let Some(message) = unsafe { posted(result) }
        && canvas_view::ipc_allowed(&url_of(web))
    {
        tell(&Tell::Canvas { message });
    }
}

unsafe extern "C" fn pressed(web: Ptr, _event: Ptr, data: Ptr) -> c_int {
    let slot = data as usize;
    let xid = with(|state| state.views.get(&slot).map(|view| view.xid));
    if let Some(xid) = xid {
        focus(xid);
        // SAFETY: a live widget.
        unsafe { (api().gtk.gtk_widget_grab_focus)(web) };
    }
    0
}

fn xdisplay() -> Ptr {
    let gtk = &api().gtk;
    // SAFETY: GTK is initialised and runs on X11.
    unsafe { (gtk.gdk_x11_display_get_xdisplay)((gtk.gdk_display_get_default)()) }
}

fn focus(window: c_ulong) {
    // SAFETY: a live X display; a window that is gone is reported through the X error handler.
    unsafe {
        (api().x.XSetInputFocus)(xdisplay(), window, 2, 0);
        (api().x.XSync)(xdisplay(), 0);
    }
}

unsafe extern "C" fn serve_canvas(request: Ptr, _data: Ptr) {
    let w = &api().web;
    // SAFETY: the request is live until it is finished below.
    let path = unsafe { owned((w.webkit_uri_scheme_request_get_path)(request)) };
    let root = with(|state| state.root.clone());
    let path = if path.is_empty() { "/" } else { &path };
    let answer = canvas_view::serve(path, root.as_deref());
    // SAFETY: the copy is GLib memory that the stream frees with `g_free`; the headers and the
    // response are handed over to WebKit.
    unsafe {
        let length = answer.body.len();
        let copy = (w.g_malloc)(length.max(1));
        std::ptr::copy_nonoverlapping(answer.body.as_ptr(), copy.cast::<u8>(), length);
        let free = std::mem::transmute::<unsafe extern "C" fn(Ptr), Callback>(api().gtk.g_free);
        let stream =
            (w.g_memory_input_stream_new_from_data)(copy, length.try_into().unwrap_or(0), free);
        let response = (w.webkit_uri_scheme_response_new)(stream, length.try_into().unwrap_or(-1));
        (w.webkit_uri_scheme_response_set_status)(response, c_uint::from(answer.status), null());
        (w.webkit_uri_scheme_response_set_content_type)(response, c(answer.mime).as_ptr());
        let headers = (w.soup_message_headers_new)(1);
        for (name, value) in answer.headers() {
            (w.soup_message_headers_append)(headers, c(name).as_ptr(), c(&value).as_ptr());
        }
        (w.webkit_uri_scheme_response_set_http_headers)(response, headers);
        (w.webkit_uri_scheme_request_finish_with_response)(request, response);
        (api().gtk.g_object_unref)(response);
        (api().gtk.g_object_unref)(stream);
    }
}

/// The web context of a profile: kept on disk for the person, in memory for agents.
fn context(kind: Kind, profile: &Path, private: bool) -> Ptr {
    let key = (profile.to_path_buf(), private);
    if let Some(found) = with(|state| state.contexts.get(&key).copied()) {
        return found;
    }
    let w = &api().web;
    // SAFETY: GTK is initialised; every string outlives its call, and the variable argument list
    // ends with a null name.
    let made = unsafe {
        let made = if private {
            (w.webkit_web_context_new_ephemeral)()
        } else {
            let data = c(&profile.join("data").to_string_lossy());
            let cache = c(&profile.join("cache").to_string_lossy());
            let manager = (w.webkit_website_data_manager_new)(
                c"base-data-directory".as_ptr(),
                data.as_ptr(),
                c"base-cache-directory".as_ptr(),
                cache.as_ptr(),
                null::<c_char>(),
            );
            let made = (w.webkit_web_context_new_with_website_data_manager)(manager);
            let cookies = (w.webkit_web_context_get_cookie_manager)(made);
            let file = c(&profile.join("cookies.sqlite").to_string_lossy());
            (w.webkit_cookie_manager_set_persistent_storage)(cookies, file.as_ptr(), 1);
            made
        };
        if kind == Kind::Canvas {
            let scheme = c(canvas_view::SCHEME);
            (w.webkit_web_context_register_uri_scheme)(
                made,
                scheme.as_ptr(),
                serve_canvas,
                null_mut(),
                null_mut(),
            );
            let security = (w.webkit_web_context_get_security_manager)(made);
            (w.webkit_security_manager_register_uri_scheme_as_secure)(security, scheme.as_ptr());
            (w.webkit_security_manager_register_uri_scheme_as_cors_enabled)(
                security,
                scheme.as_ptr(),
            );
        }
        connect(made, c"download-started", download as *const (), 0);
        made
    };
    with(|state| state.contexts.insert(key, made));
    made
}

/// The user scripts and message handlers of one view.
fn manager(kind: Kind, slot: usize) -> Ptr {
    let w = &api().web;
    // SAFETY: a fresh manager; scripts are copied by WebKit and the handlers have the signal's
    // signature.
    unsafe {
        let manager = (w.webkit_user_content_manager_new)();
        let add = |source: &str, world: Option<&CStr>| {
            let source = c(source);
            let script = match world {
                Some(world) => (w.webkit_user_script_new_for_world)(
                    source.as_ptr(),
                    1,
                    0,
                    world.as_ptr(),
                    null_mut(),
                    null_mut(),
                ),
                None => (w.webkit_user_script_new)(source.as_ptr(), 1, 0, null_mut(), null_mut()),
            };
            (w.webkit_user_content_manager_add_script)(manager, script);
        };
        let (handler, signal, heard) = match kind {
            Kind::Page => {
                add(PAGE_SCRIPT, Some(FORGE_WORLD));
                add(LOG_SCRIPT, None);
                (
                    c(LOG_HANDLER),
                    c(&format!("script-message-received::{LOG_HANDLER}")),
                    logged as *const (),
                )
            }
            Kind::Canvas => {
                add(IPC_SCRIPT, None);
                (
                    c("ipc"),
                    c("script-message-received::ipc"),
                    canvas_said as *const (),
                )
            }
        };
        connect(manager, &signal, heard, slot);
        (w.webkit_user_content_manager_register_script_message_handler)(manager, handler.as_ptr());
        manager
    }
}

fn open(open: Open) -> Result<(), String> {
    if !crate::webviews::is_forge_profile(&open.profile) {
        return Err(format!(
            "refused a browser profile outside .forge: {}",
            open.profile.display()
        ));
    }
    std::fs::create_dir_all(&open.profile)
        .map_err(|err| format!("create {}: {err}", open.profile.display()))?;
    let parent = c_ulong::from(open.parent);
    let slot = with(|state| {
        state.next += 1;
        state.next
    });
    let context = context(open.kind, &open.profile, open.private);
    let manager = manager(open.kind, slot);
    let Api { gtk, web: w, x } = api();
    // SAFETY: GTK is initialised; the new widgets are used only from this thread, and the
    // variable argument list ends with a null name.
    let (window, view, xid) = unsafe {
        let view = (w.g_object_new)(
            (w.webkit_web_view_get_type)(),
            c"web-context".as_ptr(),
            context,
            c"user-content-manager".as_ptr(),
            manager,
            null::<c_char>(),
        );
        let settings = (w.webkit_web_view_get_settings)(view);
        (w.webkit_settings_set_javascript_can_open_windows_automatically)(settings, 0);
        // Accelerated drawing inside another program's window is blank on many drivers.
        (w.webkit_settings_set_hardware_acceleration_policy)(settings, 2);
        let window = (gtk.gtk_window_new)(1);
        (gtk.gtk_container_add)(window, view);
        (gtk.gtk_widget_realize)(window);
        let xid = (gtk.gdk_x11_window_get_xid)((gtk.gtk_widget_get_window)(window));
        (x.XReparentWindow)(xdisplay(), xid, parent, 0, 0);
        (x.XSync)(xdisplay(), 0);
        (window, view, xid)
    };
    with(|state| {
        state.views.insert(
            slot,
            View {
                name: open.view,
                kind: open.kind,
                profile: open.profile,
                window,
                web: view,
                xid,
                parent,
                loading: None,
                records: RecordLimit::default(),
            },
        );
    });
    // SAFETY: each handler has its signal's C signature.
    unsafe {
        connect(view, c"load-changed", load_changed as *const (), slot);
        connect(view, c"load-failed", load_failed as *const (), slot);
        connect(view, c"web-process-terminated", crashed as *const (), slot);
        connect(view, c"decide-policy", decide as *const (), slot);
        connect(view, c"create", popup as *const (), slot);
        connect(view, c"script-dialog", dialog_opened as *const (), slot);
        connect(view, c"run-file-chooser", choose_file as *const (), slot);
        connect(view, c"permission-request", permission as *const (), slot);
        connect(
            view,
            c"notify::title",
            title_or_url_changed as *const (),
            slot,
        );
        connect(
            view,
            c"notify::uri",
            title_or_url_changed as *const (),
            slot,
        );
        connect(view, c"button-press-event", pressed as *const (), slot);
    }
    place(slot, open.place);
    // SAFETY: a live view.
    unsafe { (w.webkit_web_view_load_uri)(view, c(&open.url).as_ptr()) };
    Ok(())
}

fn place(slot: usize, place: Place) {
    let Some((window, web)) =
        with(|state| state.views.get(&slot).map(|view| (view.window, view.web)))
    else {
        return;
    };
    let (gtk, w) = (&api().gtk, &api().web);
    let edge = |value: u32| c_int::try_from(value.clamp(1, 16_384)).unwrap_or(1);
    let (width, height) = (edge(place.width), edge(place.height));
    // SAFETY: live widgets of this view.
    unsafe {
        (w.webkit_web_view_set_zoom_level)(web, place.zoom.clamp(0.1, 8.0));
        if !place.shown {
            (gtk.gtk_widget_hide)(window);
        } else {
            (gtk.gtk_window_resize)(window, width, height);
            (gtk.gtk_widget_show_all)(window);
            (gtk.gdk_window_move_resize)(
                (gtk.gtk_widget_get_window)(window),
                place.x,
                place.y,
                width,
                height,
            );
        }
        (gtk.gdk_display_flush)((gtk.gdk_display_get_default)());
    }
}

struct Evaluation {
    id: u64,
    finish: unsafe extern "C" fn(Ptr, Ptr, *mut *mut GError) -> Ptr,
    /// The older calls hand back a result that holds the value.
    wrapped: bool,
}

unsafe extern "C" fn evaluated(source: Ptr, result: Ptr, data: Ptr) {
    // SAFETY: the box made in `evaluate`, taken back exactly once.
    let asked = unsafe { Box::from_raw(data.cast::<Evaluation>()) };
    let w = &api().web;
    let mut error = null_mut();
    // SAFETY: the finish function belongs to the call that was made with this data.
    let found = unsafe { (asked.finish)(source, result, &mut error) };
    // SAFETY: an error handed to us, if any.
    if let Some((_, message)) = unsafe { error_of(error) } {
        reply(asked.id, Err(message));
        return;
    }
    if found.is_null() {
        reply(asked.id, Ok(Value::Null));
        return;
    }
    // SAFETY: `found` is a value or a result holding one, both owned by us until released.
    let answer = unsafe {
        let value = if asked.wrapped {
            (w.webkit_javascript_result_get_js_value)(found)
        } else {
            found
        };
        let answer = if (w.jsc_value_is_string)(value) != 0 {
            Ok(taken((w.jsc_value_to_string)(value)).map_or(Value::Null, Value::String))
        } else {
            match taken((w.jsc_value_to_json)(value, 0)) {
                Some(text) => serde_json::from_str(&text)
                    .map_err(|_| "the script's answer is not plain data".to_owned()),
                None => Ok(Value::Null),
            }
        };
        match (asked.wrapped, w.webkit_javascript_result_unref) {
            (true, Some(unref)) => unref(found),
            _ => (api().gtk.g_object_unref)(found),
        }
        answer
    };
    reply(asked.id, answer);
}

fn evaluate(id: u64, web: Ptr, world: World, script: &str) {
    let w = &api().web;
    let script = c(script);
    let world = (world == World::Forge).then_some(FORGE_WORLD);
    let asked = |finish, wrapped| {
        Box::into_raw(Box::new(Evaluation {
            id,
            finish,
            wrapped,
        }))
        .cast()
    };
    // SAFETY: a live view; WebKit copies the script and world name, and `evaluated` takes the box.
    unsafe {
        if let (Some(run), Some(finish)) = (
            w.webkit_web_view_evaluate_javascript,
            w.webkit_web_view_evaluate_javascript_finish,
        ) {
            run(
                web,
                script.as_ptr(),
                -1,
                world.map_or(null(), CStr::as_ptr),
                null(),
                null_mut(),
                evaluated,
                asked(finish, false),
            );
        } else if let (None, Some(run), Some(finish)) = (
            world,
            w.webkit_web_view_run_javascript,
            w.webkit_web_view_run_javascript_finish,
        ) {
            run(
                web,
                script.as_ptr(),
                null_mut(),
                evaluated,
                asked(finish, true),
            );
        } else if let (Some(world), Some(run), Some(finish)) = (
            world,
            w.webkit_web_view_run_javascript_in_world,
            w.webkit_web_view_run_javascript_in_world_finish,
        ) {
            run(
                web,
                script.as_ptr(),
                world.as_ptr(),
                null_mut(),
                evaluated,
                asked(finish, true),
            );
        } else {
            reply(id, Err("this WebKitGTK is too old to run scripts".into()));
        }
    }
}

unsafe extern "C" fn png_chunk(closure: Ptr, data: *const u8, length: c_uint) -> c_int {
    // SAFETY: `closure` is the vector `photographed` lends to cairo, and `data` holds `length`.
    unsafe {
        let out = &mut *closure.cast::<Vec<u8>>();
        out.extend_from_slice(std::slice::from_raw_parts(data, length as usize));
    }
    0
}

unsafe extern "C" fn photographed(source: Ptr, result: Ptr, data: Ptr) {
    use base64::Engine as _;
    // SAFETY: the box made in `call`, taken back exactly once.
    let id = *unsafe { Box::from_raw(data.cast::<u64>()) };
    let w = &api().web;
    let mut error = null_mut();
    // SAFETY: the result of the snapshot this callback was given to.
    let surface = unsafe { (w.webkit_web_view_get_snapshot_finish)(source, result, &mut error) };
    // SAFETY: an error handed to us, if any.
    let failed = unsafe { error_of(error) };
    if surface.is_null() {
        let why = failed.map_or_else(|| "the screenshot was empty".to_owned(), |(_, why)| why);
        reply(id, Err(why));
        return;
    }
    let mut png = Vec::<u8>::new();
    // SAFETY: cairo calls `png_chunk` with this vector only during the call; the surface is ours.
    let status = unsafe {
        let status = (w.cairo_surface_write_to_png_stream)(
            surface,
            png_chunk,
            std::ptr::from_mut(&mut png).cast(),
        );
        (w.cairo_surface_destroy)(surface);
        status
    };
    reply(
        id,
        if status == 0 {
            Ok(Value::String(
                base64::engine::general_purpose::STANDARD.encode(png),
            ))
        } else {
            Err("the screenshot could not be saved".into())
        },
    );
}

fn history(web: Ptr) -> History {
    let w = &api().web;
    // SAFETY: a live view; its list and items live as long as this turn of the loop.
    unsafe {
        let list = (w.webkit_web_view_get_back_forward_list)(web);
        let at = |step: c_int| {
            let item = (w.webkit_back_forward_list_get_nth_item)(list, step);
            (!item.is_null()).then(|| {
                (
                    owned((w.webkit_back_forward_list_item_get_uri)(item)),
                    owned((w.webkit_back_forward_list_item_get_title)(item)),
                )
            })
        };
        let mut entries: Vec<_> = (1..).map_while(|back| at(-back)).collect();
        entries.reverse();
        let current = entries.len();
        entries.extend((0..).map_while(at));
        History { current, entries }
    }
}

fn call(id: u64, name: &str, call: Call) {
    let Some(slot) = slot_of(name) else {
        reply(id, Err("the browser page is closed".into()));
        return;
    };
    let Some(web) = web_of(slot) else {
        return;
    };
    let w = &api().web;
    match call {
        Call::Load { url } => {
            let bare = |url: &str| url.split('#').next().unwrap_or("").to_owned();
            let in_page = url.contains('#') && bare(&url_of(web)) == bare(&url);
            let replaced = with(|state| {
                state.views.get_mut(&slot).and_then(|view| {
                    std::mem::replace(&mut view.loading, (!in_page && id != 0).then_some(id))
                })
            });
            if let Some(old) = replaced {
                reply(old, Err("another address was opened instead".into()));
            }
            // SAFETY: a live view.
            unsafe { (w.webkit_web_view_load_uri)(web, c(&url).as_ptr()) };
            if in_page {
                reply(id, Ok(Value::Null));
            }
        }
        Call::Reload => {
            // SAFETY: a live view.
            unsafe { (w.webkit_web_view_reload)(web) };
            reply(id, Ok(Value::Null));
        }
        Call::History => {
            let history = history(web);
            reply(
                id,
                serde_json::to_value(history).map_err(|err| err.to_string()),
            );
        }
        Call::Go { entry } => {
            let current = history(web).current;
            let step = c_int::try_from(entry)
                .ok()
                .zip(c_int::try_from(current).ok())
                .map(|(entry, current)| entry - current);
            // SAFETY: a live view and an item of its own list.
            let gone = step.is_some_and(|step| unsafe {
                let list = (w.webkit_web_view_get_back_forward_list)(web);
                let item = (w.webkit_back_forward_list_get_nth_item)(list, step);
                if item.is_null() {
                    return false;
                }
                (w.webkit_web_view_go_to_back_forward_list_item)(web, item);
                true
            });
            reply(
                id,
                if gone {
                    Ok(Value::Null)
                } else {
                    Err("that history entry does not exist".into())
                },
            );
        }
        Call::Eval { world, script } => evaluate(id, web, world, &script),
        // SAFETY: a live view; `photographed` takes the box back.
        Call::Shot => unsafe {
            (w.webkit_web_view_get_snapshot)(
                web,
                0,
                0,
                null_mut(),
                photographed,
                Box::into_raw(Box::new(id)).cast(),
            );
        },
    }
}

fn close(name: &str) {
    let Some(slot) = slot_of(name) else {
        return;
    };
    emit(slot, PageEvent::Closed);
    settle(slot, Err("the browser page is closed".into()));
    if let Some(view) = with(|state| state.views.remove(&slot)) {
        // SAFETY: the window owns the view and both go once; its signals find no slot.
        unsafe { (api().gtk.gtk_widget_destroy)(view.window) };
    }
}

fn handle(ask: Ask) {
    match ask {
        Ask::Open(wanted) => {
            let view = wanted.view.clone();
            if let Err(error) = open(wanted) {
                tell(&Tell::Failed { view, error });
            }
        }
        Ask::Place { view, place: to } => {
            if let Some(slot) = slot_of(&view) {
                place(slot, to);
            }
        }
        Ask::FocusParent { view } => {
            let parent = slot_of(&view)
                .and_then(|slot| with(|state| state.views.get(&slot).map(|view| view.parent)));
            if let Some(parent) = parent {
                focus(parent);
            }
        }
        Ask::Close { view } => close(&view),
        Ask::Root { path } => with(|state| state.root = path),
        Ask::UserAgent { view, agent } => {
            if let Some(web) = slot_of(&view).and_then(web_of) {
                let w = &api().web;
                let agent = agent.map(|agent| c(&agent));
                // SAFETY: a live view; null puts the usual user agent back.
                unsafe {
                    let settings = (w.webkit_web_view_get_settings)(web);
                    (w.webkit_settings_set_user_agent)(
                        settings,
                        agent.as_ref().map_or(null(), |agent| agent.as_ptr()),
                    );
                }
            }
        }
        Ask::Call {
            id,
            view,
            call: what,
        } => call(id, &view, what),
    }
}

unsafe extern "C" fn drain(_data: Ptr) -> c_int {
    loop {
        let next = INBOX
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .pop_front();
        match next {
            Some(Some(ask)) => handle(ask),
            // SAFETY: called on the thread that runs the loop.
            Some(None) => unsafe { (api().gtk.gtk_main_quit)() },
            None => return 0,
        }
    }
}

fn start_gtk() -> Result<Gtk, String> {
    let gtk = Gtk::load(Library::open(GTK_LIBRARIES)?)?;
    // SAFETY: called before GTK starts, on the thread that will run it.
    let started = unsafe {
        (gtk.gdk_set_allowed_backends)(c"x11".as_ptr());
        (gtk.gtk_init_check)(null_mut(), null_mut())
    };
    if started == 0 {
        return Err("an X server to draw on".to_owned());
    }
    Ok(gtk)
}

fn load() -> Result<Api, String> {
    let web = Library::open(WEB_LIBRARIES)?;
    let x = Xlib::load(Library::open(X_LIBRARIES)?)?;
    let web = Web::load(web)?;
    Ok(Api {
        gtk: start_gtk()?,
        web,
        x,
    })
}

/// Serves the window until its end of the pipe closes.
pub fn run() {
    let api_loaded = match load() {
        Ok(api) => API.get_or_init(|| api),
        Err(library) => {
            tell(&Tell::Missing { library });
            return;
        }
    };
    let idle = api_loaded.gtk.g_idle_add;
    let reader = std::thread::Builder::new()
        .name("forge-web-host-input".into())
        .spawn(move || {
            let push = |ask: Option<Ask>| {
                INBOX
                    .lock()
                    .unwrap_or_else(PoisonError::into_inner)
                    .push_back(ask);
                // SAFETY: `g_idle_add` is made to be called from any thread.
                unsafe { idle(drain, null_mut()) };
            };
            for line in std::io::stdin().lock().lines() {
                let Ok(line) = line else {
                    break;
                };
                match serde_json::from_str::<Ask>(&line) {
                    Ok(ask) => push(Some(ask)),
                    Err(error) => tracing::warn!(%error, "web host: unreadable request"),
                }
            }
            push(None);
        });
    if reader.is_err() {
        return;
    }
    tell(&Tell::Ready);
    // SAFETY: GTK was initialised on this thread.
    unsafe { (api_loaded.gtk.gtk_main)() };
}

/// What a dialog asks for.
#[derive(Debug, serde::Serialize, serde::Deserialize)]
pub enum DialogRequest {
    Folder {
        start: Option<PathBuf>,
    },
    File {
        start: Option<PathBuf>,
        filter: Option<(String, Vec<String>)>,
    },
    Save {
        start: Option<PathBuf>,
        name: String,
        filter: Option<(String, Vec<String>)>,
    },
    Confirm {
        title: String,
        text: String,
    },
}

/// `forge web-dialog`: shows one GTK dialog and returns the chosen path, or `"yes"`.
pub fn dialog(request: DialogRequest) -> Result<Option<String>, String> {
    let gtk = start_gtk()?;
    // SAFETY: GTK was initialised on this thread; every string outlives its call, the message
    // dialog's format takes exactly the one string given, and each object is released once.
    unsafe {
        let (title, action, start, name, filter) = match request {
            DialogRequest::Confirm { title, text } => {
                // Warning, yes and no buttons.
                let dialog = (gtk.gtk_message_dialog_new)(
                    null_mut(),
                    1,
                    1,
                    4,
                    c"%s".as_ptr(),
                    c(&text).as_ptr(),
                );
                (gtk.gtk_window_set_title)(dialog, c(&title).as_ptr());
                let answer = (gtk.gtk_dialog_run)(dialog);
                (gtk.gtk_widget_destroy)(dialog);
                return Ok((answer == -8).then(|| "yes".to_owned()));
            }
            DialogRequest::Folder { start } => (c"Choose a folder", 2, start, None, None),
            DialogRequest::File { start, filter } => (c"Choose a file", 0, start, None, filter),
            DialogRequest::Save {
                start,
                name,
                filter,
            } => (c"Save as", 1, start, Some(name), filter),
        };
        let chooser =
            (gtk.gtk_file_chooser_native_new)(title.as_ptr(), null_mut(), action, null(), null());
        if let Some(start) = start {
            let start = c(&start.to_string_lossy());
            (gtk.gtk_file_chooser_set_current_folder)(chooser, start.as_ptr());
        }
        if let Some(name) = name {
            (gtk.gtk_file_chooser_set_current_name)(chooser, c(&name).as_ptr());
        }
        if let Some((label, extensions)) = filter {
            let filter = (gtk.gtk_file_filter_new)();
            (gtk.gtk_file_filter_set_name)(filter, c(&label).as_ptr());
            for extension in extensions {
                (gtk.gtk_file_filter_add_pattern)(filter, c(&format!("*.{extension}")).as_ptr());
            }
            (gtk.gtk_file_chooser_add_filter)(chooser, filter);
        }
        // Accept is -3.
        let chosen = if (gtk.gtk_native_dialog_run)(chooser) == -3 {
            let name = (gtk.gtk_file_chooser_get_filename)(chooser);
            let path = (!name.is_null()).then(|| owned(name));
            if !name.is_null() {
                (gtk.g_free)(name.cast());
            }
            path
        } else {
            None
        };
        (gtk.g_object_unref)(chooser);
        Ok(chosen)
    }
}
