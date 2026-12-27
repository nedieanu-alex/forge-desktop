#![allow(unsafe_code)]

use std::collections::{BTreeMap, HashMap};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant};

use windows::Win32::Foundation::{CloseHandle, FILETIME, HANDLE, HWND, LPARAM};
use windows::Win32::Globalization::{GetUserDefaultUILanguage, LCIDToLocaleName};
use windows::Win32::Graphics::Dwm::{DWMWA_CLOAKED, DwmGetWindowAttribute};
use windows::Win32::Security::{GetTokenInformation, TOKEN_ELEVATION, TOKEN_QUERY, TokenElevation};
use windows::Win32::Storage::FileSystem::{
    GetFileVersionInfoSizeW, GetFileVersionInfoW, VerQueryValueW,
};
use windows::Win32::System::Com::{
    CLSCTX_INPROC_SERVER, COINIT_MULTITHREADED, CoCreateInstance, CoInitializeEx, CoTaskMemFree,
    CoUninitialize,
};
use windows::Win32::System::SystemInformation::{GetTickCount, GetWindowsDirectoryW};
use windows::Win32::System::Threading::{
    GetProcessTimes, OpenProcess, OpenProcessToken, PROCESS_NAME_WIN32,
    PROCESS_QUERY_LIMITED_INFORMATION, QueryFullProcessImageNameW,
};
use windows::Win32::System::Variant::VARIANT;
use windows::Win32::UI::Accessibility::*;
use windows::Win32::UI::Input::KeyboardAndMouse::{GetLastInputInfo, LASTINPUTINFO};
use windows::Win32::UI::Shell::{
    IAssocHandler, IEnumAssocHandlers, SHAssocEnumHandlersForProtocolByApplication,
};
use windows::Win32::UI::WindowsAndMessaging::{
    ES_MULTILINE, EnumWindows, FindWindowExW, GA_ROOT, GW_OWNER, GWL_EXSTYLE, GWL_STYLE,
    GetAncestor, GetClassNameW, GetForegroundWindow, GetWindow, GetWindowLongW,
    GetWindowTextLengthW, GetWindowThreadProcessId, IsHungAppWindow, IsWindowVisible,
    WS_EX_TOOLWINDOW,
};
use windows::core::{BOOL, BSTR, HRESULT, HSTRING, PWSTR};

use crate::rules::is_secret;
use crate::types::{
    Can, Elevation, PcApp, PcAppId, PcControl, PcDriver, PcError, PcLook, PcPlace, PcRef, PcStep,
    PcTree, Role,
};
use crate::worker::{Go, Worker};
use crate::{LABEL_CHARS, MAX_ROWS, VALUE_CHARS};

const APP_ANSWER_MS: u32 = 2_000;
const READ_LIMIT: Duration = Duration::from_secs(10);
const WALK_LIMIT: Duration = Duration::from_secs(6);
const STEP_LIMIT: Duration = Duration::from_secs(8);
const PERSON_MS: u32 = 2_000;
const MAX_VISITED: usize = 4_000;
const MAX_DEPTH: u8 = 40;
const MAX_CLIMB: usize = 60;
const MAX_DIALOG_TEXTS: usize = 60;
const MAX_DIALOG_PARTS: i32 = 2_000;
const DIALOG_TEXT_CHARS: usize = 2_000;
const OPENERS_KEPT: Duration = Duration::from_secs(60);
const MAX_ORIGINALS: usize = 500;
const TIMED_OUT: HRESULT = HRESULT(0x8007_05B4_u32 as i32);
const CALL_CANCELED: HRESULT = HRESULT(0x8001_0117_u32 as i32);
const CONSOLES: &[&str] = &[
    "ConsoleWindowClass",
    "PseudoConsoleWindow",
    "CASCADIA_HOSTING_WINDOW_CLASS",
];
const DIALOG_CLASS: &str = "#32770";
const STORE_FRAME_CLASS: &str = "ApplicationFrameWindow";
const STORE_APP_CLASS: &str = "Windows.UI.Core.CoreWindow";
const STORE_FRAME_PROGRAM: &str = r"System32\ApplicationFrameHost.exe";
const MAX_IN_A_FRAME: usize = 16;
const FILE_PICKER_CLASSES: &[&str] = &["DUIViewWndClassName", "SHELLDLL_DefView"];
const FILE_PICKER_IDS: &[&str] = &["FileNameControlHost"];

fn failed(err: &windows::core::Error) -> PcError {
    let code = err.code();
    if code.0 as u32 == UIA_E_TIMEOUT || code == TIMED_OUT || code == CALL_CANCELED {
        PcError::Hung
    } else {
        PcError::Failed(format!("{:#010x}", code.0))
    }
}

struct Handle(HANDLE);

impl Drop for Handle {
    fn drop(&mut self) {
        // SAFETY: the handle came from a successful open and is closed once, here.
        let _ = unsafe { CloseHandle(self.0) };
    }
}

struct Process {
    exe: PathBuf,
    started: u64,
    elevation: Elevation,
}

fn process(pid: u32) -> Option<Process> {
    // SAFETY: only asks for limited read access; the result is checked.
    let handle =
        Handle(unsafe { OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid) }.ok()?);
    let mut path = vec![0_u16; 32_768];
    let mut len = path.len() as u32;
    // SAFETY: `path` outlives the call and `len` holds its size.
    unsafe {
        QueryFullProcessImageNameW(
            handle.0,
            PROCESS_NAME_WIN32,
            PWSTR(path.as_mut_ptr()),
            &raw mut len,
        )
    }
    .ok()?;
    path.truncate(len as usize);
    let mut times = [FILETIME::default(); 4];
    let [created, exited, kernel, user] = &mut times;
    // SAFETY: four distinct, writable FILETIME values.
    unsafe { GetProcessTimes(handle.0, created, exited, kernel, user) }.ok()?;
    let started = (u64::from(created.dwHighDateTime) << 32) | u64::from(created.dwLowDateTime);
    Some(Process {
        exe: PathBuf::from(String::from_utf16_lossy(&path)),
        started,
        elevation: elevation(&handle),
    })
}

fn elevation(process: &Handle) -> Elevation {
    let mut token = HANDLE::default();
    // SAFETY: the process handle is open and `token` is writable.
    if unsafe { OpenProcessToken(process.0, TOKEN_QUERY, &raw mut token) }.is_err() {
        return Elevation::Unknown;
    }
    let token = Handle(token);
    let mut found = TOKEN_ELEVATION::default();
    let mut wrote = 0;
    // SAFETY: the buffer is one TOKEN_ELEVATION and its size is given.
    let asked = unsafe {
        GetTokenInformation(
            token.0,
            TokenElevation,
            Some((&raw mut found).cast()),
            size_of::<TOKEN_ELEVATION>() as u32,
            &raw mut wrote,
        )
    };
    match asked {
        Ok(()) if found.TokenIsElevated == 0 => Elevation::Normal,
        Ok(()) => Elevation::Elevated,
        Err(_) => Elevation::Unknown,
    }
}

fn did_not_run(err: &windows::core::Error) -> bool {
    [
        UIA_E_ELEMENTNOTENABLED,
        UIA_E_NOTSUPPORTED,
        UIA_E_INVALIDOPERATION,
    ]
    .contains(&(err.code().0 as u32))
}

fn inside(block: &[u8], at: *const core::ffi::c_void, bytes: usize) -> Option<&[u8]> {
    let start = (at as usize).checked_sub(block.as_ptr() as usize)?;
    block
        .get(start..start.checked_add(bytes)?)
        .filter(|part| !part.is_empty())
}

fn units(bytes: &[u8]) -> Vec<u16> {
    bytes
        .as_chunks::<2>()
        .0
        .iter()
        .map(|pair| u16::from_le_bytes(*pair))
        .collect()
}

fn original_name(exe: &Path) -> Option<String> {
    let file = HSTRING::from(exe);
    // SAFETY: `file` is a valid string for the whole function.
    let size = unsafe { GetFileVersionInfoSizeW(&file, None) };
    if size == 0 {
        return None;
    }
    let mut block = vec![0_u8; size as usize];
    // SAFETY: `block` has the size the system asked for.
    unsafe { GetFileVersionInfoW(&file, None, size, block.as_mut_ptr().cast()) }.ok()?;
    let ask = |key: &str| {
        let mut at = std::ptr::null_mut();
        let mut len = 0;
        // SAFETY: `block` was filled above and outlives the call; the answer is not followed here.
        unsafe {
            VerQueryValueW(
                block.as_ptr().cast(),
                &HSTRING::from(key),
                &raw mut at,
                &raw mut len,
            )
        }
        .as_bool()
        .then_some((at.cast_const(), len as usize))
    };
    let (table, bytes) = ask(r"\VarFileInfo\Translation")?;
    let table = units(inside(&block, table, bytes)?);
    let (language, page) = (table.first()?, table.get(1)?);
    let (text, chars) = ask(&format!(
        r"\StringFileInfo\{language:04x}{page:04x}\OriginalFilename"
    ))?;
    let text = String::from_utf16_lossy(&units(inside(&block, text, chars.checked_mul(2)?)?));
    let text = text.trim_end_matches('\0').trim();
    let text = text
        .strip_suffix(".mui")
        .or_else(|| text.strip_suffix(".MUI"))
        .unwrap_or(text);
    (!text.is_empty()).then(|| text.to_owned())
}

#[derive(Clone, Copy)]
struct Shown {
    outer: HWND,
    app: HWND,
}

impl Shown {
    fn all(outer: HWND) -> Vec<Self> {
        Self::inside(outer, |frame| {
            process(owner_pid(frame)).is_some_and(|host| is_the_frame_program(&host.exe))
        })
    }

    fn inside(outer: HWND, of_windows: impl Fn(HWND) -> bool) -> Vec<Self> {
        let itself = vec![Shown { outer, app: outer }];
        if class_of(outer) != STORE_FRAME_CLASS || cloaked(outer) || !of_windows(outer) {
            return itself;
        }
        let class = HSTRING::from(STORE_APP_CLASS);
        let mut found: Vec<Self> = Vec::new();
        while found.len() < MAX_IN_A_FRAME {
            let after = found.last().map(|last| last.app);
            // SAFETY: a plain question about window handles; `class` outlives the call.
            let next = unsafe { FindWindowExW(Some(outer), after, &class, None) };
            match next {
                Ok(app) if !app.is_invalid() => found.push(Shown { outer, app }),
                _ => break,
            }
        }
        if found.is_empty() { itself } else { found }
    }

    fn pid(self) -> u32 {
        owner_pid(self.app)
    }
}

fn is_the_frame_program(exe: &Path) -> bool {
    let mut folder = [0_u16; 260];
    // SAFETY: the buffer's length is passed with it.
    let len = unsafe { GetWindowsDirectoryW(Some(&mut folder)) } as usize;
    let Some(folder) = folder.get(..len).filter(|folder| !folder.is_empty()) else {
        return false;
    };
    let wanted = Path::new(&String::from_utf16_lossy(folder)).join(STORE_FRAME_PROGRAM);
    wanted.to_string_lossy().to_lowercase() == exe.to_string_lossy().to_lowercase()
}

fn cloaked(window: HWND) -> bool {
    let mut why = 0_u32;
    // SAFETY: `why` is writable and its size is given.
    let asked = unsafe {
        DwmGetWindowAttribute(
            window,
            DWMWA_CLOAKED,
            (&raw mut why).cast(),
            size_of::<u32>() as u32,
        )
    };
    asked.is_err() || why != 0
}

fn windows() -> Vec<Shown> {
    unsafe extern "system" fn keep(window: HWND, list: LPARAM) -> BOOL {
        // SAFETY: `list` is the vector below, which lives until EnumWindows returns.
        unsafe { &mut *(list.0 as *mut Vec<HWND>) }.push(window);
        BOOL(1)
    }
    let mut found: Vec<HWND> = Vec::new();
    // SAFETY: the callback only gets the address of `found` and runs before this returns.
    let _ = unsafe { EnumWindows(Some(keep), LPARAM((&raw mut found) as isize)) };
    // SAFETY: plain questions about a window handle, which may already be gone.
    found.retain(|window| unsafe { IsWindowVisible(*window) }.as_bool());
    found.into_iter().flat_map(Shown::all).collect()
}

fn owner_pid(window: HWND) -> u32 {
    let mut pid = 0;
    // SAFETY: `pid` is writable; a dead handle leaves it 0.
    unsafe { GetWindowThreadProcessId(window, Some(&raw mut pid)) };
    pid
}

fn class_of(window: HWND) -> String {
    let mut name = [0_u16; 256];
    // SAFETY: the buffer's length is passed with it.
    let len = unsafe { GetClassNameW(window, &mut name) };
    String::from_utf16_lossy(&name[..usize::try_from(len).unwrap_or(0)])
}

fn owner(window: HWND) -> Option<HWND> {
    let framed = class_of(window) == STORE_APP_CLASS;
    // SAFETY: plain questions about a window handle.
    let outer = framed.then(|| unsafe { GetAncestor(window, GA_ROOT) });
    let window = outer.filter(|outer| !outer.is_invalid()).unwrap_or(window);
    // SAFETY: a plain question about a window handle.
    unsafe { GetWindow(window, GW_OWNER) }
        .ok()
        .filter(|owner| !owner.is_invalid())
}

fn shown_as_an_app(window: HWND) -> bool {
    // SAFETY: plain questions about window handles.
    unsafe {
        let style = GetWindowLongW(window, GWL_EXSTYLE) as u32;
        style & WS_EX_TOOLWINDOW.0 == 0
            && GetWindowTextLengthW(window) > 0
            && owner(window).is_none_or(|owner| !IsWindowVisible(owner).as_bool())
    }
}

fn windows_of(pid: u32) -> Vec<HWND> {
    windows()
        .into_iter()
        .filter(|window| window.pid() == pid)
        .map(|window| window.app)
        .collect()
}

fn link_openers() -> Option<Vec<PathBuf>> {
    // SAFETY: paired with `Apartment` when it succeeds; when it does not, COM runs here already.
    let _apartment = unsafe { CoInitializeEx(None, COINIT_MULTITHREADED) }
        .is_ok()
        .then_some(Apartment);
    let mut found = Vec::new();
    for protocol in ["http", "https"] {
        // SAFETY: COM calls on this thread; each name is read once and then freed.
        unsafe {
            let list: IEnumAssocHandlers =
                SHAssocEnumHandlersForProtocolByApplication(&HSTRING::from(protocol)).ok()?;
            loop {
                let mut one: [Option<IAssocHandler>; 1] = [None];
                let mut count = 0;
                list.Next(&mut one, Some(&raw mut count)).ok()?;
                let [Some(handler)] = one else {
                    break;
                };
                let name = handler.GetName().ok()?;
                let text = name.to_string();
                CoTaskMemFree(Some(name.as_ptr().cast()));
                found.push(PathBuf::from(text.ok()?));
            }
        }
    }
    Some(found)
}

fn opens_links(exe: &Path, openers: &[PathBuf]) -> bool {
    let plain = |path: &Path| path.to_string_lossy().replace('/', "\\").to_lowercase();
    let exe = plain(exe);
    openers.iter().any(|opener| {
        let folder = opener
            .parent()
            .filter(|folder| folder.parent().is_some_and(|up| up.parent().is_some()))
            .map(|folder| format!("{}\\", plain(folder)));
        plain(opener) == exe || folder.is_some_and(|folder| exe.starts_with(&folder))
    })
}

fn app_of(
    windows: &[HWND],
    process: Process,
    pid: u32,
    original: Option<String>,
    opens_links: bool,
) -> PcApp {
    PcApp {
        name: process
            .exe
            .file_stem()
            .map(|stem| stem.to_string_lossy().into_owned())
            .unwrap_or_default(),
        original,
        opens_links,
        loose: None,
        refused: None,
        windows: u32::try_from(windows.len()).unwrap_or(u32::MAX),
        elevation: process.elevation,
        console: windows
            .iter()
            .any(|window| CONSOLES.contains(&class_of(*window).as_str())),
        id: PcAppId {
            pid,
            started: process.started,
            exe: process.exe,
            judged: String::new(),
        },
    }
}

fn same_process(app: &PcAppId) -> Result<Process, PcError> {
    process(app.pid)
        .filter(|now| now.started == app.started && now.exe == app.exe)
        .ok_or(PcError::Gone)
}

struct Kept {
    app: PcAppId,
    row: PcControl,
    element: IUIAutomationElement,
}

struct Reader {
    automation: IUIAutomation2,
    walker: IUIAutomationTreeWalker,
    wanted: IUIAutomationCacheRequest,
    refs: Vec<Kept>,
    refs_epoch: u64,
    _apartment: Apartment,
}

struct Apartment;

impl Drop for Apartment {
    fn drop(&mut self) {
        // SAFETY: made only after a successful CoInitializeEx on this same thread.
        unsafe { CoUninitialize() };
    }
}

const WANTED: [UIA_PROPERTY_ID; 21] = [
    UIA_ProcessIdPropertyId,
    UIA_ControlTypePropertyId,
    UIA_NamePropertyId,
    UIA_AutomationIdPropertyId,
    UIA_ClassNamePropertyId,
    UIA_HelpTextPropertyId,
    UIA_IsEnabledPropertyId,
    UIA_IsPasswordPropertyId,
    UIA_IsDialogPropertyId,
    UIA_NativeWindowHandlePropertyId,
    UIA_IsInvokePatternAvailablePropertyId,
    UIA_IsValuePatternAvailablePropertyId,
    UIA_ValueIsReadOnlyPropertyId,
    UIA_IsTogglePatternAvailablePropertyId,
    UIA_ToggleToggleStatePropertyId,
    UIA_IsSelectionItemPatternAvailablePropertyId,
    UIA_SelectionItemIsSelectedPropertyId,
    UIA_IsExpandCollapsePatternAvailablePropertyId,
    UIA_ExpandCollapseExpandCollapseStatePropertyId,
    UIA_WindowIsModalPropertyId,
    UIA_IsTextPatternAvailablePropertyId,
];

fn start() -> Result<Reader, PcError> {
    let off = |err: windows::core::Error| PcError::Unavailable {
        why: format!(
            "Windows UI Automation did not start ({:#010x})",
            err.code().0
        ),
    };
    // SAFETY: this thread belongs to the reader alone; `Apartment` undoes it at the end.
    unsafe { CoInitializeEx(None, COINIT_MULTITHREADED) }
        .ok()
        .map_err(off)?;
    let apartment = Apartment;
    // SAFETY: COM is ready on this thread, and every object made here stays on it.
    unsafe {
        let automation: IUIAutomation2 =
            CoCreateInstance(&CUIAutomation8, None, CLSCTX_INPROC_SERVER).map_err(off)?;
        automation.SetAutoSetFocus(false).map_err(off)?;
        automation
            .SetConnectionTimeout(APP_ANSWER_MS)
            .map_err(off)?;
        automation
            .SetTransactionTimeout(APP_ANSWER_MS)
            .map_err(off)?;
        let wanted = automation.CreateCacheRequest().map_err(off)?;
        for property in WANTED {
            wanted.AddProperty(property).map_err(off)?;
        }
        let walker = automation.ControlViewWalker().map_err(off)?;
        Ok(Reader {
            automation,
            walker,
            wanted,
            refs: Vec::new(),
            refs_epoch: 0,
            _apartment: apartment,
        })
    }
}

fn next(
    found: windows::core::Result<IUIAutomationElement>,
) -> Result<Option<IUIAutomationElement>, PcError> {
    match found {
        Ok(element) => Ok(Some(element)),
        Err(err) => match failed(&err) {
            PcError::Hung => Err(PcError::Hung),
            _ => Ok(None),
        },
    }
}

fn cached(element: &IUIAutomationElement, property: UIA_PROPERTY_ID) -> Option<VARIANT> {
    // SAFETY: reads a property that the cache request of this element asked for.
    unsafe { element.GetCachedPropertyValue(property) }.ok()
}

fn cached_flag(element: &IUIAutomationElement, property: UIA_PROPERTY_ID) -> bool {
    cached(element, property).is_some_and(|value| bool::try_from(&value).unwrap_or(false))
}

fn cached_number(element: &IUIAutomationElement, property: UIA_PROPERTY_ID) -> Option<i32> {
    i32::try_from(&cached(element, property)?).ok()
}

fn letters(text: &BSTR) -> impl Iterator<Item = char> + '_ {
    char::decode_utf16(text.iter().copied()).map(|c| c.unwrap_or(char::REPLACEMENT_CHARACTER))
}

fn cut(text: &BSTR, limit: usize) -> String {
    let mut from = letters(text);
    let mut out: String = from.by_ref().take(limit).collect();
    if from.next().is_some() {
        out.push('…');
    }
    out
}

fn cached_cut(element: &IUIAutomationElement, property: UIA_PROPERTY_ID, limit: usize) -> String {
    cached(element, property)
        .and_then(|value| BSTR::try_from(&value).ok())
        .map(|text| cut(&text, limit))
        .unwrap_or_default()
}

fn cached_text(element: &IUIAutomationElement, property: UIA_PROPERTY_ID) -> String {
    cached_cut(element, property, LABEL_CHARS)
}

fn cached_pid(element: &IUIAutomationElement) -> Option<u32> {
    cached_number(element, UIA_ProcessIdPropertyId).and_then(|pid| u32::try_from(pid).ok())
}

fn is_password(element: &IUIAutomationElement) -> bool {
    cached(element, UIA_IsPasswordPropertyId)
        .and_then(|value| bool::try_from(&value).ok())
        .unwrap_or(true)
}

fn kind(element: &IUIAutomationElement) -> UIA_CONTROLTYPE_ID {
    UIA_CONTROLTYPE_ID(cached_number(element, UIA_ControlTypePropertyId).unwrap_or_default())
}

fn role_of(element: &IUIAutomationElement, class: &str) -> Role {
    if cached_flag(element, UIA_IsDialogPropertyId) || class == DIALOG_CLASS {
        return Role::Dialog;
    }
    [
        (UIA_WindowControlTypeId, Role::Window),
        (UIA_ButtonControlTypeId, Role::Button),
        (UIA_SplitButtonControlTypeId, Role::SplitButton),
        (UIA_CheckBoxControlTypeId, Role::CheckBox),
        (UIA_RadioButtonControlTypeId, Role::RadioButton),
        (UIA_TabItemControlTypeId, Role::Tab),
        (UIA_MenuControlTypeId, Role::Menu),
        (UIA_MenuItemControlTypeId, Role::MenuItem),
        (UIA_ListControlTypeId, Role::List),
        (UIA_ListItemControlTypeId, Role::ListItem),
        (UIA_TreeControlTypeId, Role::Tree),
        (UIA_TreeItemControlTypeId, Role::TreeItem),
        (UIA_TableControlTypeId, Role::Table),
        (UIA_DataGridControlTypeId, Role::Table),
        (UIA_DataItemControlTypeId, Role::Row),
        (UIA_HeaderControlTypeId, Role::Header),
        (UIA_HeaderItemControlTypeId, Role::Header),
        (UIA_EditControlTypeId, Role::Edit),
        (UIA_DocumentControlTypeId, Role::Document),
        (UIA_ComboBoxControlTypeId, Role::ComboBox),
        (UIA_SpinnerControlTypeId, Role::Number),
        (UIA_SliderControlTypeId, Role::Slider),
        (UIA_ProgressBarControlTypeId, Role::Progress),
        (UIA_HyperlinkControlTypeId, Role::Link),
        (UIA_TextControlTypeId, Role::Text),
        (UIA_ImageControlTypeId, Role::Image),
        (UIA_GroupControlTypeId, Role::Group),
        (UIA_PaneControlTypeId, Role::Group),
    ]
    .into_iter()
    .find(|(id, _)| *id == kind(element))
    .map_or(Role::Other, |(_, role)| role)
}

fn window_of(element: &IUIAutomationElement) -> Option<HWND> {
    let window = cached_number(element, UIA_NativeWindowHandlePropertyId)?;
    let window = HWND(window as isize as *mut core::ffi::c_void);
    (!window.is_invalid()).then_some(window)
}

fn many_lines(element: &IUIAutomationElement, role: Role) -> bool {
    role == Role::Document
        || (role == Role::Edit
            && window_of(element).is_some_and(|window| {
                class_of(window).to_lowercase().contains("edit")
                    // SAFETY: a plain question about a window handle.
                    && unsafe { GetWindowLongW(window, GWL_STYLE) } & ES_MULTILINE != 0
            }))
}

fn control(element: &IUIAutomationElement, at: PcRef, depth: u8) -> PcControl {
    let class = cached_text(element, UIA_ClassNamePropertyId);
    let role = role_of(element, &class);
    let flag = |property| cached_flag(element, property);
    let takes_value = flag(UIA_IsValuePatternAvailablePropertyId);
    let can = Can {
        press: flag(UIA_IsInvokePatternAvailablePropertyId),
        set_text: takes_value && !flag(UIA_ValueIsReadOnlyPropertyId),
        toggle: flag(UIA_IsTogglePatternAvailablePropertyId),
        select: flag(UIA_IsSelectionItemPatternAvailablePropertyId),
        expand: flag(UIA_IsExpandCollapsePatternAvailablePropertyId),
    };
    let on = if can.toggle {
        cached_number(element, UIA_ToggleToggleStatePropertyId)
            .map(|state| state == ToggleState_On.0)
    } else if can.select {
        Some(flag(UIA_SelectionItemIsSelectedPropertyId))
    } else if can.expand {
        cached_number(element, UIA_ExpandCollapseExpandCollapseStatePropertyId)
            .map(|state| state == ExpandCollapseState_Expanded.0)
    } else {
        None
    };
    let mut control = PcControl {
        at,
        depth,
        role,
        name: cached_text(element, UIA_NamePropertyId),
        id: cached_text(element, UIA_AutomationIdPropertyId),
        class,
        help: cached_text(element, UIA_HelpTextPropertyId),
        enabled: flag(UIA_IsEnabledPropertyId),
        password: is_password(element),
        value_chars: None,
        many_lines: many_lines(element, role),
        on,
        can,
    };
    if !is_secret(&control) && takes_value && role != Role::Link {
        let value = value_of(element);
        if let Some(value) = &value
            && role.holds_text()
            && !control.name.is_empty()
            && cut(value, LABEL_CHARS).starts_with(control.name.trim_end_matches('…'))
        {
            control.name.clear();
        }
        control.value_chars = value.map(|value| letters(&value).take(VALUE_CHARS + 1).count());
    }
    control
}

fn value_of(element: &IUIAutomationElement) -> Option<BSTR> {
    // SAFETY: a COM call on the reader's own thread; an app that is slow ends it with an error.
    unsafe {
        element
            .GetCurrentPatternAs::<IUIAutomationValuePattern>(UIA_ValuePatternId)
            .and_then(|pattern| pattern.CurrentValue())
    }
    .ok()
}

fn shown_text(element: &IUIAutomationElement) -> Option<BSTR> {
    if is_password(element) {
        return None;
    }
    let flag = |property| cached_flag(element, property);
    if flag(UIA_IsValuePatternAvailablePropertyId) {
        return (flag(UIA_ValueIsReadOnlyPropertyId) || !flag(UIA_IsEnabledPropertyId))
            .then(|| value_of(element))
            .flatten();
    }
    if !flag(UIA_IsTextPatternAvailablePropertyId) {
        return None;
    }
    // SAFETY: COM calls on the reader's own thread; an app that is slow ends them with an error.
    unsafe {
        element
            .GetCurrentPatternAs::<IUIAutomationTextPattern>(UIA_TextPatternId)
            .and_then(|pattern| pattern.DocumentRange())
            .and_then(|range| range.GetText(DIALOG_TEXT_CHARS as i32 + 1))
    }
    .ok()
}

fn worth_a_row(control: &PcControl) -> bool {
    let can = control.can;
    let acts = can.press || can.set_text || can.toggle || can.select || can.expand;
    match control.role {
        Role::Window | Role::Dialog => true,
        role if role.holds_text() => true,
        _ => acts || !control.name.trim().is_empty(),
    }
}

fn has_inside(element: &IUIAutomationElement, control: &PcControl) -> bool {
    let kind = kind(element);
    let own_parts = kind == UIA_ScrollBarControlTypeId || kind == UIA_TitleBarControlTypeId;
    let text = control.role.holds_text() && control.can.set_text && control.role != Role::ComboBox;
    !(own_parts || text || control.role == Role::Edit)
}

fn is_frame_part(element: &IUIAutomationElement) -> bool {
    let kind = kind(element);
    kind == UIA_ScrollBarControlTypeId || kind == UIA_TitleBarControlTypeId
}

impl Reader {
    fn roots(&self, app: &PcAppId) -> Result<Vec<IUIAutomationElement>, PcError> {
        let windows = windows_of(app.pid);
        if windows.is_empty() {
            return Err(PcError::Gone);
        }
        let mut roots = Vec::new();
        for window in windows {
            // SAFETY: plain question about a window handle.
            if unsafe { IsHungAppWindow(window) }.as_bool() {
                return Err(PcError::Hung);
            }
            // SAFETY: COM call on this thread; a window that closed meanwhile gives an error.
            let found = unsafe {
                self.automation
                    .ElementFromHandleBuildCache(window, &self.wanted)
            };
            if let Some(root) = next(found)?
                && cached_pid(&root) == Some(app.pid)
            {
                roots.push(root);
            }
        }
        Ok(roots)
    }

    fn read(&mut self, app: &PcAppId, find: Option<&str>, epoch: u64) -> Result<PcTree, PcError> {
        self.refs.clear();
        self.refs_epoch = epoch;
        same_process(app)?;
        let find = find.map(str::to_lowercase);
        let end = Instant::now() + WALK_LIMIT;
        let mut tree = PcTree::default();
        let mut visited = 0;
        for root in self.roots(app)? {
            let mut stack = vec![(root, 0_u8)];
            while let Some((element, depth)) = stack.pop() {
                visited += 1;
                if tree.rows.len() >= MAX_ROWS || visited > MAX_VISITED || Instant::now() > end {
                    tree.more = true;
                    return Ok(tree);
                }
                if depth > 0 {
                    // SAFETY: COM call on this thread with this thread's own objects.
                    let sibling = unsafe {
                        self.walker
                            .GetNextSiblingElementBuildCache(&element, &self.wanted)
                    };
                    stack.extend(next(sibling)?.map(|sibling| (sibling, depth)));
                }
                if cached_pid(&element) != Some(app.pid) || is_password(&element) {
                    continue;
                }
                if is_frame_part(&element) {
                    continue;
                }
                let at = PcRef(u32::try_from(self.refs.len() + 1).unwrap_or(u32::MAX));
                let row = control(&element, at, depth);
                if is_secret(&row) {
                    continue;
                }
                if depth < MAX_DEPTH && has_inside(&element, &row) {
                    // SAFETY: as above.
                    let child = unsafe {
                        self.walker
                            .GetFirstChildElementBuildCache(&element, &self.wanted)
                    };
                    stack.extend(next(child)?.map(|child| (child, depth + 1)));
                }
                let asked = find.as_ref().is_none_or(|find| {
                    row.name.to_lowercase().contains(find) || row.role.word().contains(find)
                });
                if asked && worth_a_row(&row) {
                    self.refs.push(Kept {
                        app: app.clone(),
                        row: row.clone(),
                        element,
                    });
                    tree.rows.push(row);
                }
            }
        }
        Ok(tree)
    }

    fn kept(&self, app: &PcAppId, at: PcRef, epoch: u64) -> Result<&Kept, PcError> {
        (at.0 as usize)
            .checked_sub(1)
            .and_then(|index| self.refs.get(index))
            .filter(|kept| self.refs_epoch == epoch && kept.app == *app)
            .ok_or(PcError::Stale(at))
    }

    fn fresh(
        &self,
        app: &PcAppId,
        at: PcRef,
        epoch: u64,
    ) -> Result<(IUIAutomationElement, PcControl), PcError> {
        same_process(app)?;
        let kept = self.kept(app, at, epoch)?;
        // SAFETY: COM call on this thread; a control that is gone gives an error.
        let element = next(unsafe { kept.element.BuildUpdatedCache(&self.wanted) })?
            .ok_or(PcError::Stale(at))?;
        if cached_pid(&element) != Some(app.pid) {
            return Err(PcError::Stale(at));
        }
        let now = control(&element, at, 0);
        if !now.is_still(&kept.row) {
            return Err(PcError::Stale(at));
        }
        Ok((element, now))
    }

    fn holds(
        &self,
        root: &IUIAutomationElement,
        property: UIA_PROPERTY_ID,
        value: &VARIANT,
    ) -> Result<bool, PcError> {
        // SAFETY: COM calls on this thread; `value` lives through the first one.
        let found = unsafe {
            let is = self
                .automation
                .CreatePropertyCondition(property, value)
                .map_err(|err| failed(&err))?;
            root.FindFirst(TreeScope_Subtree, &is)
        };
        match found {
            Ok(_) => Ok(true),
            Err(err) if err.code().is_ok() => Ok(false),
            Err(err) => Err(failed(&err)),
        }
    }

    fn place(&self, app: &PcAppId, element: &IUIAutomationElement) -> Result<PcPlace, PcError> {
        let mut place = PcPlace::default();
        for root in self.roots(app)? {
            place.asks_password |=
                self.holds(&root, UIA_IsPasswordPropertyId, &VARIANT::from(true))?;
            for class in FILE_PICKER_CLASSES {
                place.picks_file |=
                    self.holds(&root, UIA_ClassNamePropertyId, &VARIANT::from(*class))?;
            }
            for id in FILE_PICKER_IDS {
                place.picks_file |=
                    self.holds(&root, UIA_AutomationIdPropertyId, &VARIANT::from(*id))?;
            }
        }
        let mut at = element.clone();
        for _ in 0..MAX_CLIMB {
            if cached_pid(&at) != Some(app.pid) {
                return Ok(place);
            }
            if self.is_dialog(&at) {
                let (texts, words) = self.texts(&at)?;
                place.dialog_text = texts;
                place.silent_dialog = !words;
                return Ok(place);
            }
            if kind(&at) == UIA_WindowControlTypeId {
                return Ok(place);
            }
            // SAFETY: COM call on this thread with this thread's own objects.
            let parent = unsafe { self.walker.GetParentElementBuildCache(&at, &self.wanted) };
            match next(parent)? {
                Some(parent) => at = parent,
                None => return Ok(place),
            }
        }
        Err(PcError::NotPossible)
    }

    fn is_dialog(&self, element: &IUIAutomationElement) -> bool {
        match role_of(element, &cached_text(element, UIA_ClassNamePropertyId)) {
            Role::Dialog => return true,
            Role::Menu | Role::List => return false,
            _ => {}
        }
        cached_flag(element, UIA_WindowIsModalPropertyId)
            || window_of(element)
                .and_then(owner)
                // SAFETY: plain question about a window handle.
                .is_some_and(|owner| unsafe { IsWindowVisible(owner) }.as_bool())
    }

    fn texts(&self, dialog: &IUIAutomationElement) -> Result<(Vec<String>, bool), PcError> {
        let mut texts = vec![cached_cut(dialog, UIA_NamePropertyId, DIALOG_TEXT_CHARS)];
        let mut words = false;
        // SAFETY: COM calls on this thread with this thread's own objects.
        unsafe {
            let all = self
                .automation
                .CreateTrueCondition()
                .map_err(|err| failed(&err))?;
            let found = dialog
                .FindAllBuildCache(TreeScope_Descendants, &all, &self.wanted)
                .map_err(|err| failed(&err))?;
            let count = found.Length().map_err(|err| failed(&err))?;
            if count > MAX_DIALOG_PARTS {
                return Err(PcError::NotPossible);
            }
            for n in 0..count {
                let element = found.GetElement(n).map_err(|err| failed(&err))?;
                let role = role_of(&element, "");
                if is_frame_part(&element)
                    || kind(&element) == UIA_MenuBarControlTypeId
                    || matches!(
                        role,
                        Role::Button | Role::SplitButton | Role::Menu | Role::MenuItem
                    )
                {
                    continue;
                }
                let name = cached_cut(&element, UIA_NamePropertyId, DIALOG_TEXT_CHARS);
                let shown = shown_text(&element).map(|text| cut(&text, DIALOG_TEXT_CHARS));
                for text in [Some(name), shown].into_iter().flatten() {
                    if text.chars().count() > DIALOG_TEXT_CHARS {
                        return Err(PcError::NotPossible);
                    }
                    if text.chars().any(char::is_alphanumeric) {
                        words |= role != Role::CheckBox;
                        texts.push(text);
                    }
                }
                if texts.len() > MAX_DIALOG_TEXTS {
                    return Err(PcError::NotPossible);
                }
            }
        }
        Ok((texts, words))
    }

    fn look(&self, app: &PcAppId, at: PcRef, epoch: u64) -> Result<PcLook, PcError> {
        let (element, control) = self.fresh(app, at, epoch)?;
        let place = self.place(app, &element)?;
        Ok(PcLook { control, place })
    }

    fn act(
        &self,
        app: &PcAppId,
        step: &PcStep,
        seen: &PcControl,
        epoch: u64,
        live: &AtomicU64,
        go: &Go,
    ) -> Result<(), PcError> {
        let at = step.at();
        let (element, now) = self.fresh(app, at, epoch)?;
        let read = &self.kept(app, at, epoch)?.row;
        if !step.still_fits(read, &now) || !step.still_fits(seen, &now) || is_secret(&now) {
            return Err(PcError::Stale(at));
        }
        let last_check = || {
            go.act()?;
            if live.load(Ordering::SeqCst) == epoch {
                Ok(())
            } else {
                Err(PcError::Stale(at))
            }
        };
        let no_pattern = |err: windows::core::Error| {
            if err.code().is_ok() {
                PcError::NotPossible
            } else {
                failed(&err)
            }
        };
        // SAFETY: COM calls on this thread; the pattern belongs to `element`, which is alive.
        let done = unsafe {
            match step {
                PcStep::Press { .. } => {
                    let pattern = element
                        .GetCurrentPatternAs::<IUIAutomationInvokePattern>(UIA_InvokePatternId)
                        .map_err(no_pattern)?;
                    last_check()?;
                    pattern.Invoke()
                }
                PcStep::SetText { text, .. } => {
                    let pattern = element
                        .GetCurrentPatternAs::<IUIAutomationValuePattern>(UIA_ValuePatternId)
                        .map_err(no_pattern)?;
                    let text = BSTR::from(text.as_str());
                    last_check()?;
                    pattern.SetValue(&text)
                }
                PcStep::Toggle { .. } => {
                    let pattern = element
                        .GetCurrentPatternAs::<IUIAutomationTogglePattern>(UIA_TogglePatternId)
                        .map_err(no_pattern)?;
                    last_check()?;
                    pattern.Toggle()
                }
                PcStep::Select { .. } => {
                    let pattern = element
                        .GetCurrentPatternAs::<IUIAutomationSelectionItemPattern>(
                            UIA_SelectionItemPatternId,
                        )
                        .map_err(no_pattern)?;
                    last_check()?;
                    pattern.Select()
                }
                PcStep::Expand { open, .. } => {
                    let pattern = element
                        .GetCurrentPatternAs::<IUIAutomationExpandCollapsePattern>(
                            UIA_ExpandCollapsePatternId,
                        )
                        .map_err(no_pattern)?;
                    last_check()?;
                    if *open {
                        pattern.Expand()
                    } else {
                        pattern.Collapse()
                    }
                }
            }
        };
        match done {
            Ok(()) => Ok(()),
            Err(err) if did_not_run(&err) => Err(failed(&err)),
            Err(_) => Err(PcError::MayHaveRun),
        }
    }
}

struct Openers {
    at: Instant,
    exes: Option<Arc<Vec<PathBuf>>>,
}

fn locked<T>(slot: &Mutex<T>) -> MutexGuard<'_, T> {
    slot.lock().unwrap_or_else(PoisonError::into_inner)
}

pub(crate) struct WindowsPc {
    reader: Worker<Reader>,
    epoch: Arc<AtomicU64>,
    originals: Mutex<HashMap<PcAppId, Option<String>>>,
    openers: Mutex<Option<Openers>>,
}

impl std::fmt::Debug for WindowsPc {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("WindowsPc")
    }
}

impl WindowsPc {
    pub(crate) fn new() -> Self {
        WindowsPc {
            reader: Worker::new(start),
            epoch: Arc::default(),
            originals: Mutex::default(),
            openers: Mutex::default(),
        }
    }

    fn original(&self, process: &Process, pid: u32) -> Option<String> {
        let id = PcAppId {
            pid,
            started: process.started,
            exe: process.exe.clone(),
            judged: String::new(),
        };
        if let Some(known) = locked(&self.originals).get(&id) {
            return known.clone();
        }
        let original = original_name(&process.exe);
        let mut kept = locked(&self.originals);
        if kept.len() > MAX_ORIGINALS {
            kept.clear();
        }
        kept.insert(id, original.clone());
        original
    }

    fn opens_links(&self, exe: &Path) -> bool {
        let known = locked(&self.openers)
            .as_ref()
            .filter(|known| known.at.elapsed() < OPENERS_KEPT)
            .map(|known| known.exes.clone());
        let exes = known.unwrap_or_else(|| {
            let exes = link_openers().map(Arc::new);
            *locked(&self.openers) = Some(Openers {
                at: Instant::now(),
                exes: exes.clone(),
            });
            exes
        });
        exes.is_none_or(|openers| opens_links(exe, &openers))
    }

    fn facts(&self, windows: &[HWND], process: Process, pid: u32) -> PcApp {
        let original = self.original(&process, pid);
        let opens_links = self.opens_links(&process.exe);
        app_of(windows, process, pid, original, opens_links)
    }

    fn ending<T>(&self, done: Result<T, PcError>) -> Result<T, PcError> {
        if matches!(done, Err(PcError::Hung | PcError::MayHaveRun)) {
            self.drop_refs();
        }
        done
    }

    fn epoch(&self) -> u64 {
        self.epoch.load(Ordering::SeqCst)
    }
}

impl PcDriver for WindowsPc {
    fn apps(&self) -> Result<Vec<PcApp>, PcError> {
        let mut by_pid: BTreeMap<u32, Vec<Shown>> = BTreeMap::new();
        for window in windows() {
            by_pid.entry(window.pid()).or_default().push(window);
        }
        Ok(by_pid
            .into_iter()
            .filter(|(_, windows)| windows.iter().any(|window| shown_as_an_app(window.outer)))
            .filter_map(|(pid, windows)| {
                let windows: Vec<HWND> = windows.iter().map(|window| window.app).collect();
                Some(self.facts(&windows, process(pid)?, pid))
            })
            .collect())
    }

    fn app(&self, app: &PcAppId) -> Result<PcApp, PcError> {
        let process = same_process(app)?;
        let windows = windows_of(app.pid);
        if windows.is_empty() {
            return Err(PcError::Gone);
        }
        Ok(self.facts(&windows, process, app.pid))
    }

    fn read(&self, app: &PcAppId, find: Option<&str>) -> Result<PcTree, PcError> {
        let epoch = self.epoch.fetch_add(1, Ordering::SeqCst) + 1;
        let (app, find) = (app.clone(), find.map(str::to_owned));
        self.ending(self.reader.call(READ_LIMIT, move |reader, _| {
            reader.read(&app, find.as_deref(), epoch)
        }))
    }

    fn look(&self, app: &PcAppId, at: PcRef) -> Result<PcLook, PcError> {
        let (app, epoch) = (app.clone(), self.epoch());
        self.ending(
            self.reader
                .call(STEP_LIMIT, move |reader, _| reader.look(&app, at, epoch)),
        )
    }

    fn act(&self, app: &PcAppId, step: &PcStep, seen: &PcControl) -> Result<(), PcError> {
        let (app, step, seen, epoch) = (app.clone(), step.clone(), seen.clone(), self.epoch());
        let live = Arc::clone(&self.epoch);
        self.ending(self.reader.call(STEP_LIMIT, move |reader, go| {
            reader.act(&app, &step, &seen, epoch, &live, go)
        }))
    }

    fn person_is_in(&self, app: &PcAppId) -> Result<bool, PcError> {
        // SAFETY: a plain question; no window in front gives a null handle, whose pid is 0.
        let front = Shown::all(unsafe { GetForegroundWindow() });
        if front.iter().all(|window| window.pid() != app.pid) {
            return Ok(false);
        }
        let mut last = LASTINPUTINFO {
            cbSize: size_of::<LASTINPUTINFO>() as u32,
            dwTime: 0,
        };
        // SAFETY: `last` is writable and holds its own size.
        if !unsafe { GetLastInputInfo(&raw mut last) }.as_bool() {
            return Ok(true);
        }
        // SAFETY: takes nothing and only reads the clock.
        let now = unsafe { GetTickCount() };
        Ok(now.wrapping_sub(last.dwTime) < PERSON_MS)
    }

    fn language(&self) -> Option<String> {
        let mut name = [0_u16; 85];
        // SAFETY: the buffer's length is passed with it.
        let len =
            unsafe { LCIDToLocaleName(u32::from(GetUserDefaultUILanguage()), Some(&mut name), 0) };
        let len = usize::try_from(len).ok()?.checked_sub(1)?;
        Some(String::from_utf16_lossy(&name[..len]))
    }

    fn drop_refs(&self) {
        self.epoch.fetch_add(1, Ordering::SeqCst);
    }

    fn rest(&self) {
        self.drop_refs();
        self.reader.rest();
        if let Ok(mut originals) = self.originals.try_lock() {
            originals.clear();
        }
        if let Ok(mut openers) = self.openers.try_lock() {
            openers.take();
        }
    }
}
