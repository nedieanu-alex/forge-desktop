//! Functions of GTK, WebKitGTK and Xlib, looked up when first needed. Nothing here is linked.

// The fields keep the C names they are looked up by.
#![allow(unsafe_code, non_snake_case, clippy::too_many_arguments)]

use std::ffi::{CString, c_char, c_double, c_int, c_long, c_uint, c_ulong, c_void};

pub type Ptr = *mut c_void;
pub type Str = *const c_char;
pub type Callback = unsafe extern "C" fn();
pub type ReadyCallback = unsafe extern "C" fn(Ptr, Ptr, Ptr);
pub type IdleCallback = unsafe extern "C" fn(Ptr) -> c_int;
pub type SchemeCallback = unsafe extern "C" fn(Ptr, Ptr);
pub type WriteCallback = unsafe extern "C" fn(Ptr, *const u8, c_uint) -> c_int;

#[repr(C)]
pub struct GError {
    pub domain: u32,
    pub code: c_int,
    pub message: *mut c_char,
}

/// One loaded library; its symbol lookup also reaches the libraries it needs itself.
#[derive(Clone, Copy)]
pub struct Library(Ptr);

impl Library {
    /// The first of `names` that loads, else the first name as the thing that is missing.
    pub fn open(names: &[&str]) -> Result<Library, String> {
        for name in names {
            let Ok(name) = CString::new(*name) else {
                continue;
            };
            // SAFETY: a NUL-terminated name; the handle is kept for the life of the process.
            let handle = unsafe { libc::dlopen(name.as_ptr(), libc::RTLD_NOW) };
            if !handle.is_null() {
                return Ok(Library(handle));
            }
        }
        Err(names.first().copied().unwrap_or_default().to_owned())
    }

    fn symbol(self, name: &str) -> Result<Ptr, String> {
        let text = CString::new(name).map_err(|_| name.to_owned())?;
        // SAFETY: a live handle and a NUL-terminated name.
        let found = unsafe { libc::dlsym(self.0, text.as_ptr()) };
        if found.is_null() {
            Err(format!("a library with {name}"))
        } else {
            Ok(found)
        }
    }
}

macro_rules! api {
    ($table:ident { $($name:ident: $type:ty,)* } optional { $($extra:ident: $other:ty,)* }) => {
        #[derive(Clone, Copy)]
        pub struct $table {
            $(pub $name: $type,)*
            $(pub $extra: Option<$other>,)*
        }

        impl $table {
            pub fn load(library: Library) -> Result<Self, String> {
                // SAFETY: each symbol is the C function of that name, declared with the
                // signature its library's header gives it.
                unsafe {
                    Ok(Self {
                        $($name: std::mem::transmute::<Ptr, $type>(
                            library.symbol(stringify!($name))?,
                        ),)*
                        $($extra: library
                            .symbol(stringify!($extra))
                            .ok()
                            .map(|found| std::mem::transmute::<Ptr, $other>(found)),)*
                    })
                }
            }
        }
    };
}

api!(Gtk {
    gdk_set_allowed_backends: unsafe extern "C" fn(Str),
    gtk_init_check: unsafe extern "C" fn(Ptr, Ptr) -> c_int,
    gtk_main: unsafe extern "C" fn(),
    gtk_main_quit: unsafe extern "C" fn(),
    gtk_window_new: unsafe extern "C" fn(c_int) -> Ptr,
    gtk_window_resize: unsafe extern "C" fn(Ptr, c_int, c_int),
    gtk_container_add: unsafe extern "C" fn(Ptr, Ptr),
    gtk_widget_realize: unsafe extern "C" fn(Ptr),
    gtk_widget_show_all: unsafe extern "C" fn(Ptr),
    gtk_widget_hide: unsafe extern "C" fn(Ptr),
    gtk_widget_destroy: unsafe extern "C" fn(Ptr),
    gtk_widget_get_window: unsafe extern "C" fn(Ptr) -> Ptr,
    gtk_widget_grab_focus: unsafe extern "C" fn(Ptr),
    gtk_file_chooser_native_new: unsafe extern "C" fn(Str, Ptr, c_int, Str, Str) -> Ptr,
    gtk_native_dialog_run: unsafe extern "C" fn(Ptr) -> c_int,
    gtk_file_chooser_set_current_folder: unsafe extern "C" fn(Ptr, Str) -> c_int,
    gtk_file_chooser_set_current_name: unsafe extern "C" fn(Ptr, Str),
    gtk_file_chooser_get_filename: unsafe extern "C" fn(Ptr) -> *mut c_char,
    gtk_file_chooser_add_filter: unsafe extern "C" fn(Ptr, Ptr),
    gtk_file_filter_new: unsafe extern "C" fn() -> Ptr,
    gtk_file_filter_set_name: unsafe extern "C" fn(Ptr, Str),
    gtk_file_filter_add_pattern: unsafe extern "C" fn(Ptr, Str),
    gtk_message_dialog_new: unsafe extern "C" fn(Ptr, c_int, c_int, c_int, Str, ...) -> Ptr,
    gtk_dialog_run: unsafe extern "C" fn(Ptr) -> c_int,
    gtk_window_set_title: unsafe extern "C" fn(Ptr, Str),
    gdk_display_get_default: unsafe extern "C" fn() -> Ptr,
    gdk_display_flush: unsafe extern "C" fn(Ptr),
    gdk_x11_display_get_xdisplay: unsafe extern "C" fn(Ptr) -> Ptr,
    gdk_x11_window_get_xid: unsafe extern "C" fn(Ptr) -> c_ulong,
    gdk_window_move_resize: unsafe extern "C" fn(Ptr, c_int, c_int, c_int, c_int),
    g_free: unsafe extern "C" fn(Ptr),
    g_error_free: unsafe extern "C" fn(*mut GError),
    g_object_unref: unsafe extern "C" fn(Ptr),
    g_idle_add: unsafe extern "C" fn(IdleCallback, Ptr) -> c_uint,
    g_signal_connect_data: unsafe extern "C" fn(Ptr, Str, Callback, Ptr, Ptr, c_int) -> c_ulong,
} optional {});

api!(Web {
    webkit_web_view_get_type: unsafe extern "C" fn() -> usize,
    g_object_new: unsafe extern "C" fn(usize, Str, ...) -> Ptr,
    webkit_website_data_manager_new: unsafe extern "C" fn(Str, ...) -> Ptr,
    webkit_web_context_new_with_website_data_manager: unsafe extern "C" fn(Ptr) -> Ptr,
    webkit_web_context_new_ephemeral: unsafe extern "C" fn() -> Ptr,
    webkit_web_context_get_cookie_manager: unsafe extern "C" fn(Ptr) -> Ptr,
    webkit_cookie_manager_set_persistent_storage: unsafe extern "C" fn(Ptr, Str, c_int),
    webkit_web_context_register_uri_scheme:
        unsafe extern "C" fn(Ptr, Str, SchemeCallback, Ptr, Ptr),
    webkit_web_context_get_security_manager: unsafe extern "C" fn(Ptr) -> Ptr,
    webkit_security_manager_register_uri_scheme_as_secure: unsafe extern "C" fn(Ptr, Str),
    webkit_security_manager_register_uri_scheme_as_cors_enabled: unsafe extern "C" fn(Ptr, Str),
    webkit_uri_scheme_request_get_path: unsafe extern "C" fn(Ptr) -> Str,
    webkit_uri_scheme_response_new: unsafe extern "C" fn(Ptr, i64) -> Ptr,
    webkit_uri_scheme_response_set_status: unsafe extern "C" fn(Ptr, c_uint, Str),
    webkit_uri_scheme_response_set_content_type: unsafe extern "C" fn(Ptr, Str),
    webkit_uri_scheme_response_set_http_headers: unsafe extern "C" fn(Ptr, Ptr),
    webkit_uri_scheme_request_finish_with_response: unsafe extern "C" fn(Ptr, Ptr),
    soup_message_headers_new: unsafe extern "C" fn(c_int) -> Ptr,
    soup_message_headers_append: unsafe extern "C" fn(Ptr, Str, Str),
    soup_message_headers_get_one: unsafe extern "C" fn(Ptr, Str) -> Str,
    g_memory_input_stream_new_from_data: unsafe extern "C" fn(Ptr, isize, Callback) -> Ptr,
    g_malloc: unsafe extern "C" fn(usize) -> Ptr,
    webkit_user_content_manager_new: unsafe extern "C" fn() -> Ptr,
    webkit_user_content_manager_add_script: unsafe extern "C" fn(Ptr, Ptr),
    webkit_user_content_manager_register_script_message_handler:
        unsafe extern "C" fn(Ptr, Str) -> c_int,
    webkit_user_script_new: unsafe extern "C" fn(Str, c_int, c_int, Ptr, Ptr) -> Ptr,
    webkit_user_script_new_for_world: unsafe extern "C" fn(Str, c_int, c_int, Str, Ptr, Ptr) -> Ptr,
    webkit_web_view_get_settings: unsafe extern "C" fn(Ptr) -> Ptr,
    webkit_settings_set_javascript_can_open_windows_automatically: unsafe extern "C" fn(Ptr, c_int),
    webkit_settings_set_hardware_acceleration_policy: unsafe extern "C" fn(Ptr, c_int),
    webkit_settings_set_user_agent: unsafe extern "C" fn(Ptr, Str),
    webkit_web_view_load_uri: unsafe extern "C" fn(Ptr, Str),
    webkit_web_view_reload: unsafe extern "C" fn(Ptr),
    webkit_web_view_get_uri: unsafe extern "C" fn(Ptr) -> Str,
    webkit_web_view_get_title: unsafe extern "C" fn(Ptr) -> Str,
    webkit_web_view_set_zoom_level: unsafe extern "C" fn(Ptr, c_double),
    webkit_web_view_get_back_forward_list: unsafe extern "C" fn(Ptr) -> Ptr,
    webkit_back_forward_list_get_nth_item: unsafe extern "C" fn(Ptr, c_int) -> Ptr,
    webkit_back_forward_list_item_get_uri: unsafe extern "C" fn(Ptr) -> Str,
    webkit_back_forward_list_item_get_title: unsafe extern "C" fn(Ptr) -> Str,
    webkit_web_view_go_to_back_forward_list_item: unsafe extern "C" fn(Ptr, Ptr),
    webkit_navigation_policy_decision_get_navigation_action: unsafe extern "C" fn(Ptr) -> Ptr,
    webkit_navigation_action_get_request: unsafe extern "C" fn(Ptr) -> Ptr,
    webkit_uri_request_get_uri: unsafe extern "C" fn(Ptr) -> Str,
    webkit_response_policy_decision_get_response: unsafe extern "C" fn(Ptr) -> Ptr,
    webkit_response_policy_decision_is_mime_type_supported: unsafe extern "C" fn(Ptr) -> c_int,
    webkit_uri_response_get_uri: unsafe extern "C" fn(Ptr) -> Str,
    webkit_uri_response_get_status_code: unsafe extern "C" fn(Ptr) -> c_uint,
    webkit_uri_response_get_http_headers: unsafe extern "C" fn(Ptr) -> Ptr,
    webkit_policy_decision_use: unsafe extern "C" fn(Ptr),
    webkit_policy_decision_ignore: unsafe extern "C" fn(Ptr),
    webkit_script_dialog_get_message: unsafe extern "C" fn(Ptr) -> Str,
    webkit_file_chooser_request_cancel: unsafe extern "C" fn(Ptr),
    webkit_permission_request_deny: unsafe extern "C" fn(Ptr),
    webkit_download_cancel: unsafe extern "C" fn(Ptr),
    webkit_javascript_result_get_js_value: unsafe extern "C" fn(Ptr) -> Ptr,
    jsc_value_is_string: unsafe extern "C" fn(Ptr) -> c_int,
    jsc_value_to_string: unsafe extern "C" fn(Ptr) -> *mut c_char,
    jsc_value_to_json: unsafe extern "C" fn(Ptr, c_uint) -> *mut c_char,
    webkit_web_view_get_snapshot:
        unsafe extern "C" fn(Ptr, c_int, c_int, Ptr, ReadyCallback, Ptr),
    webkit_web_view_get_snapshot_finish:
        unsafe extern "C" fn(Ptr, Ptr, *mut *mut GError) -> Ptr,
    cairo_surface_write_to_png_stream: unsafe extern "C" fn(Ptr, WriteCallback, Ptr) -> c_int,
    cairo_surface_destroy: unsafe extern "C" fn(Ptr),
} optional {
    webkit_web_view_evaluate_javascript:
        unsafe extern "C" fn(Ptr, Str, isize, Str, Str, Ptr, ReadyCallback, Ptr),
    webkit_web_view_evaluate_javascript_finish:
        unsafe extern "C" fn(Ptr, Ptr, *mut *mut GError) -> Ptr,
    webkit_web_view_run_javascript: unsafe extern "C" fn(Ptr, Str, Ptr, ReadyCallback, Ptr),
    webkit_web_view_run_javascript_finish:
        unsafe extern "C" fn(Ptr, Ptr, *mut *mut GError) -> Ptr,
    webkit_web_view_run_javascript_in_world:
        unsafe extern "C" fn(Ptr, Str, Str, Ptr, ReadyCallback, Ptr),
    webkit_web_view_run_javascript_in_world_finish:
        unsafe extern "C" fn(Ptr, Ptr, *mut *mut GError) -> Ptr,
    webkit_javascript_result_unref: unsafe extern "C" fn(Ptr),
});

pub type IoHandler = unsafe extern "C" fn(Ptr) -> c_int;

api!(Xlib {
    XReparentWindow: unsafe extern "C" fn(Ptr, c_ulong, c_ulong, c_int, c_int) -> c_int,
    XSetInputFocus: unsafe extern "C" fn(Ptr, c_ulong, c_int, c_long) -> c_int,
    XSync: unsafe extern "C" fn(Ptr, c_int) -> c_int,
    XSetIOErrorHandler: unsafe extern "C" fn(IoHandler) -> Option<IoHandler>,
} optional {});
