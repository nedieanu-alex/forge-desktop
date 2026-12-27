//! Other apps on macOS, through the Accessibility API. Like the other drivers it sends no mouse
//! or keyboard input and never moves the focus. This file only asks the system; what to do with
//! the answers is in `mac_model.rs`. It is compiled on the build PC and has not run on a Mac.
#![allow(unsafe_code)]

use std::collections::BTreeMap;
use std::ffi::c_void;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, Instant};

use core_foundation::array::CFArray;
use core_foundation::base::{CFType, TCFType};
use core_foundation::boolean::CFBoolean;
use core_foundation::dictionary::CFDictionary;
use core_foundation::number::CFNumber;
use core_foundation::string::CFString;
use core_foundation_sys::array::CFArrayRef;
use core_foundation_sys::base::{CFRange, CFTypeRef};
use core_foundation_sys::dictionary::{CFDictionaryGetValueIfPresent, CFDictionaryRef};
use core_foundation_sys::locale::CFLocaleCopyPreferredLanguages;
use core_foundation_sys::string::{CFStringGetCharacters, CFStringGetLength, CFStringRef};

use crate::mac_model::{
    Ax, Ids, NOT_TRUSTED, Reader, Signature, TRUSTED_SIGNER, ax_error, elevation_of, judge,
    text_from,
};
use crate::types::{
    Elevation, PcApp, PcAppId, PcControl, PcDriver, PcError, PcLook, PcRef, PcStep, PcTree,
};
use crate::worker::Worker;

const MESSAGE_LIMIT: f32 = 2.0;
const READ_LIMIT: Duration = Duration::from_secs(10);
const STEP_LIMIT: Duration = Duration::from_secs(8);
const LIST_LIMIT: Duration = Duration::from_secs(4);
const PERSON_SECONDS: f64 = 2.0;
const MAX_APPS: usize = 200;
const MAX_WINDOWS: isize = 100;
const MAX_UNITS: isize = 20_000;

const ON_SCREEN_ONLY: u32 = 1;
const NO_DESKTOP_ELEMENTS: u32 = 16;
const SIGNING_INFORMATION: u32 = 2;
const HID_STATE: i32 = 1;
const ANY_INPUT: u32 = u32::MAX;

#[link(name = "ApplicationServices", kind = "framework")]
unsafe extern "C" {
    fn AXIsProcessTrusted() -> u8;
    fn AXUIElementCreateSystemWide() -> CFTypeRef;
    fn AXUIElementCreateApplication(pid: i32) -> CFTypeRef;
    fn AXUIElementSetMessagingTimeout(element: CFTypeRef, seconds: f32) -> i32;
    fn AXUIElementGetPid(element: CFTypeRef, pid: *mut i32) -> i32;
    fn AXUIElementCopyAttributeValue(
        element: CFTypeRef,
        attribute: CFStringRef,
        value: *mut CFTypeRef,
    ) -> i32;
    fn AXUIElementGetAttributeValueCount(
        element: CFTypeRef,
        attribute: CFStringRef,
        count: *mut isize,
    ) -> i32;
    fn AXUIElementCopyAttributeValues(
        element: CFTypeRef,
        attribute: CFStringRef,
        index: isize,
        max: isize,
        values: *mut CFArrayRef,
    ) -> i32;
    fn AXUIElementIsAttributeSettable(
        element: CFTypeRef,
        attribute: CFStringRef,
        settable: *mut u8,
    ) -> i32;
    fn AXUIElementSetAttributeValue(
        element: CFTypeRef,
        attribute: CFStringRef,
        value: CFTypeRef,
    ) -> i32;
    fn AXUIElementCopyActionNames(element: CFTypeRef, names: *mut CFArrayRef) -> i32;
    fn AXUIElementPerformAction(element: CFTypeRef, action: CFStringRef) -> i32;
}

#[link(name = "CoreGraphics", kind = "framework")]
unsafe extern "C" {
    static kCGWindowOwnerPID: CFStringRef;
    static kCGWindowLayer: CFStringRef;
    fn CGWindowListCopyWindowInfo(options: u32, window: u32) -> CFArrayRef;
    fn CGEventSourceSecondsSinceLastEventType(state: i32, kind: u32) -> f64;
}

#[link(name = "Security", kind = "framework")]
unsafe extern "C" {
    static kSecGuestAttributePid: CFStringRef;
    static kSecCodeInfoIdentifier: CFStringRef;
    static kSecCodeInfoTeamIdentifier: CFStringRef;
    static kSecCodeInfoPList: CFStringRef;
    fn SecCodeCopyGuestWithAttributes(
        host: CFTypeRef,
        attributes: CFDictionaryRef,
        flags: u32,
        guest: *mut CFTypeRef,
    ) -> i32;
    fn SecCodeCopySigningInformation(
        code: CFTypeRef,
        flags: u32,
        information: *mut CFDictionaryRef,
    ) -> i32;
    fn SecCodeCheckValidity(code: CFTypeRef, flags: u32, requirement: CFTypeRef) -> i32;
    fn SecRequirementCreateWithString(
        text: CFStringRef,
        flags: u32,
        requirement: *mut CFTypeRef,
    ) -> i32;
}

#[link(name = "CoreServices", kind = "framework")]
unsafe extern "C" {
    fn LSCopyAllHandlersForURLScheme(scheme: CFStringRef) -> CFArrayRef;
}

/// Takes over a reference a `Create` or `Copy` call returned.
fn owned(value: CFTypeRef) -> Option<CFType> {
    // SAFETY: the caller passes a reference it owns, or null.
    (!value.is_null()).then(|| unsafe { CFType::wrap_under_create_rule(value) })
}

fn items(array: CFArrayRef) -> Vec<CFType> {
    let Some(array) = owned(array.cast()).and_then(|array| array.downcast::<CFArray>()) else {
        return Vec::new();
    };
    array
        .iter()
        // SAFETY: the items of a CFArray of objects are objects, kept alive by the retain.
        .map(|item| unsafe { CFType::wrap_under_get_rule(*item as CFTypeRef) })
        .collect()
}

fn entry(dictionary: CFDictionaryRef, key: CFStringRef) -> Option<CFType> {
    let mut value: *const c_void = std::ptr::null();
    // SAFETY: a live dictionary and key; the value is retained before the dictionary can go.
    unsafe {
        (CFDictionaryGetValueIfPresent(dictionary, key.cast(), &mut value) != 0)
            .then(|| CFType::wrap_under_get_rule(value as CFTypeRef))
    }
}

/// Read as UTF-16: `CFString`'s own conversion panics on half a surrogate pair.
fn string(value: &CFType) -> Option<String> {
    let text = value.downcast::<CFString>()?;
    let text = text.as_concrete_TypeRef();
    // SAFETY: a live string.
    let length = unsafe { CFStringGetLength(text) }.clamp(0, MAX_UNITS);
    let mut units = vec![0_u16; usize::try_from(length).ok()?];
    let range = CFRange {
        location: 0,
        length,
    };
    // SAFETY: the range lies inside the string and the buffer holds it.
    unsafe { CFStringGetCharacters(text, range, units.as_mut_ptr()) };
    Some(text_from(&units))
}

fn number(value: &CFType) -> Option<i64> {
    value
        .downcast::<CFNumber>()
        .and_then(|number| number.to_i64())
        .or_else(|| {
            value
                .downcast::<CFBoolean>()
                .map(|flag| i64::from(bool::from(flag)))
        })
}

/// The Accessibility API.
struct Elements;

impl Elements {
    fn attribute(&self, node: &CFType, name: &str) -> Result<Option<CFType>, PcError> {
        let name = CFString::new(name);
        let mut value: CFTypeRef = std::ptr::null();
        // SAFETY: a live element and string; `value` is owned by us when the call succeeds.
        let code = unsafe {
            AXUIElementCopyAttributeValue(
                node.as_CFTypeRef(),
                name.as_concrete_TypeRef(),
                &mut value,
            )
        };
        ax_error(code)?;
        Ok((code == 0).then(|| owned(value)).flatten())
    }

    fn array(
        &self,
        node: &CFType,
        name: &str,
        limit: isize,
    ) -> Result<(Vec<CFType>, bool), PcError> {
        let name = CFString::new(name);
        let mut count: isize = 0;
        // SAFETY: a live element and string, and a place for the number.
        let code = unsafe {
            AXUIElementGetAttributeValueCount(
                node.as_CFTypeRef(),
                name.as_concrete_TypeRef(),
                &mut count,
            )
        };
        ax_error(code)?;
        if code != 0 || count <= 0 || limit <= 0 {
            return Ok((Vec::new(), code == 0 && count > 0));
        }
        let mut values: CFArrayRef = std::ptr::null();
        // SAFETY: as above; the array is owned by us when the call succeeds.
        let code = unsafe {
            AXUIElementCopyAttributeValues(
                node.as_CFTypeRef(),
                name.as_concrete_TypeRef(),
                0,
                count.min(limit),
                &mut values,
            )
        };
        ax_error(code)?;
        let found = if code == 0 { items(values) } else { Vec::new() };
        Ok((found, count > limit))
    }

    fn set(&self, node: &CFType, name: &str, value: &CFType) -> Result<(), PcError> {
        let name = CFString::new(name);
        // SAFETY: live objects for the length of the call.
        let code = unsafe {
            AXUIElementSetAttributeValue(
                node.as_CFTypeRef(),
                name.as_concrete_TypeRef(),
                value.as_CFTypeRef(),
            )
        };
        match code {
            0 => Ok(()),
            // Not being there is a refusal here, not an empty answer.
            -25205 | -25212 => Err(PcError::NotPossible),
            _ => ax_error(code),
        }
    }
}

impl Ax for Elements {
    type Node = CFType;

    fn pid(&self, node: &CFType) -> Option<u32> {
        let mut pid = 0;
        // SAFETY: a live element and a place for the number.
        let code = unsafe { AXUIElementGetPid(node.as_CFTypeRef(), &mut pid) };
        (code == 0).then(|| u32::try_from(pid).ok()).flatten()
    }

    fn text(&self, node: &CFType, name: &str) -> Result<Option<String>, PcError> {
        Ok(self.attribute(node, name)?.as_ref().and_then(string))
    }

    fn flag(&self, node: &CFType, name: &str) -> Result<Option<bool>, PcError> {
        Ok(self.number(node, name)?.map(|value| value != 0))
    }

    fn number(&self, node: &CFType, name: &str) -> Result<Option<i64>, PcError> {
        Ok(self.attribute(node, name)?.as_ref().and_then(number))
    }

    fn settable(&self, node: &CFType, name: &str) -> Result<bool, PcError> {
        let name = CFString::new(name);
        let mut settable = 0;
        // SAFETY: a live element and string, and a place for the answer.
        let code = unsafe {
            AXUIElementIsAttributeSettable(
                node.as_CFTypeRef(),
                name.as_concrete_TypeRef(),
                &mut settable,
            )
        };
        ax_error(code)?;
        Ok(code == 0 && settable != 0)
    }

    fn element(&self, node: &CFType, name: &str) -> Result<Option<CFType>, PcError> {
        self.attribute(node, name)
    }

    fn children(&self, node: &CFType, limit: usize) -> Result<(Vec<CFType>, bool), PcError> {
        self.array(
            node,
            "AXChildren",
            isize::try_from(limit).unwrap_or(isize::MAX),
        )
    }

    fn windows(&self, pid: u32) -> Result<Vec<CFType>, PcError> {
        let pid = i32::try_from(pid).map_err(|_| PcError::Gone)?;
        // SAFETY: creating an element for a process number; it is ours to release.
        let app = owned(unsafe { AXUIElementCreateApplication(pid) }).ok_or(PcError::Gone)?;
        match self.array(&app, "AXWindows", MAX_WINDOWS)? {
            (all, false) => Ok(all),
            (_, true) => Err(PcError::NotPossible),
        }
    }

    fn actions(&self, node: &CFType) -> Result<Vec<String>, PcError> {
        let mut names: CFArrayRef = std::ptr::null();
        // SAFETY: a live element; the array is owned by us when the call succeeds.
        let code = unsafe { AXUIElementCopyActionNames(node.as_CFTypeRef(), &mut names) };
        ax_error(code)?;
        if code != 0 {
            return Ok(Vec::new());
        }
        Ok(items(names).iter().take(16).filter_map(string).collect())
    }

    fn perform(&self, node: &CFType, action: &str) -> Result<(), PcError> {
        let action = CFString::new(action);
        // SAFETY: live objects for the length of the call.
        let code =
            unsafe { AXUIElementPerformAction(node.as_CFTypeRef(), action.as_concrete_TypeRef()) };
        match code {
            0 => Ok(()),
            -25205 | -25212 => Err(PcError::NotPossible),
            _ => ax_error(code),
        }
    }

    fn set_text(&self, node: &CFType, text: &str) -> Result<(), PcError> {
        self.set(node, "AXValue", &CFString::new(text).as_CFType())
    }

    fn set_flag(&self, node: &CFType, name: &str, on: bool) -> Result<(), PcError> {
        self.set(node, name, &CFBoolean::from(on).as_CFType())
    }
}

/// What the system says about a process.
struct Process {
    exe: PathBuf,
    started: u64,
    elevation: Elevation,
}

fn process(pid: u32) -> Option<Process> {
    let pid = i32::try_from(pid).ok()?;
    let mut path = [0_u8; libc::PROC_PIDPATHINFO_MAXSIZE as usize];
    // SAFETY: the buffer and its length.
    let length = unsafe {
        libc::proc_pidpath(
            pid,
            path.as_mut_ptr().cast(),
            libc::PROC_PIDPATHINFO_MAXSIZE as u32,
        )
    };
    let length = usize::try_from(length).ok().filter(|length| *length > 0)?;
    let exe = PathBuf::from(String::from_utf8(path.get(..length)?.to_vec()).ok()?);
    // SAFETY: an all-zero proc_bsdinfo is a valid one to be filled in.
    let mut info: libc::proc_bsdinfo = unsafe { std::mem::zeroed() };
    let size = i32::try_from(std::mem::size_of::<libc::proc_bsdinfo>()).ok()?;
    // SAFETY: the structure and its size, as PROC_PIDTBSDINFO wants them.
    let got = unsafe {
        libc::proc_pidinfo(
            pid,
            libc::PROC_PIDTBSDINFO,
            0,
            std::ptr::from_mut(&mut info).cast(),
            size,
        )
    };
    if got != size {
        return None;
    }
    // SAFETY: these calls have no preconditions.
    let me = unsafe {
        Ids {
            user: (libc::getuid(), libc::geteuid()),
            group: (libc::getgid(), libc::getegid()),
        }
    };
    let theirs = Ids {
        user: (info.pbi_ruid, info.pbi_uid),
        group: (info.pbi_rgid, info.pbi_gid),
    };
    let raises = std::fs::metadata(&exe).is_ok_and(|file| file.permissions().mode() & 0o6000 != 0);
    Some(Process {
        started: info
            .pbi_start_tvsec
            .wrapping_mul(1_000_000)
            .wrapping_add(info.pbi_start_tvusec),
        elevation: elevation_of(Some(theirs), me, raises),
        exe,
    })
}

/// The signature of the code a process is running, checked against its files.
fn signature(pid: u32) -> Option<Signature> {
    let pid = CFNumber::from(i32::try_from(pid).ok()?);
    // SAFETY: a constant string of the Security framework.
    let key = unsafe { CFString::wrap_under_get_rule(kSecGuestAttributePid) };
    let attributes = CFDictionary::from_CFType_pairs(&[(key, pid.as_CFType())]);
    let mut code: CFTypeRef = std::ptr::null();
    // SAFETY: no host, a live dictionary and a place for the result.
    let status = unsafe {
        SecCodeCopyGuestWithAttributes(
            std::ptr::null(),
            attributes.as_concrete_TypeRef(),
            0,
            &mut code,
        )
    };
    let code = (status == 0).then(|| owned(code)).flatten()?;
    // SAFETY: a live code object; no requirement means its own signature.
    let valid = unsafe { SecCodeCheckValidity(code.as_CFTypeRef(), 0, std::ptr::null()) } == 0;
    let anchor = CFString::new(TRUSTED_SIGNER);
    let mut requirement: CFTypeRef = std::ptr::null();
    // SAFETY: a live string and a place for the result.
    let status = unsafe {
        SecRequirementCreateWithString(anchor.as_concrete_TypeRef(), 0, &mut requirement)
    };
    let requirement = (status == 0).then(|| owned(requirement)).flatten()?;
    // SAFETY: live objects.
    let apple =
        unsafe { SecCodeCheckValidity(code.as_CFTypeRef(), 0, requirement.as_CFTypeRef()) } == 0;
    let mut information: CFDictionaryRef = std::ptr::null();
    // SAFETY: a live code object and a place for the dictionary.
    let status = unsafe {
        SecCodeCopySigningInformation(code.as_CFTypeRef(), SIGNING_INFORMATION, &mut information)
    };
    let information = (status == 0).then(|| owned(information.cast())).flatten()?;
    let information = information.as_CFTypeRef() as CFDictionaryRef;
    // SAFETY: constant strings of the Security framework.
    let (identifier, team, plist) = unsafe {
        (
            kSecCodeInfoIdentifier,
            kSecCodeInfoTeamIdentifier,
            kSecCodeInfoPList,
        )
    };
    let bundle_key = CFString::new("CFBundleIdentifier");
    let bundle = entry(information, plist).and_then(|plist| {
        entry(
            plist.as_CFTypeRef() as CFDictionaryRef,
            bundle_key.as_concrete_TypeRef(),
        )
        .as_ref()
        .and_then(string)
    });
    Some(Signature {
        identifier: entry(information, identifier).as_ref().and_then(string),
        team: entry(information, team).as_ref().and_then(string),
        bundle,
        valid,
        apple,
    })
}

/// The bundle identifiers registered to open web links.
fn link_openers() -> Vec<String> {
    let scheme = CFString::new("https");
    // SAFETY: a live string; the array, or null, is ours.
    let found = unsafe { LSCopyAllHandlersForURLScheme(scheme.as_concrete_TypeRef()) };
    items(found)
        .iter()
        .filter_map(string)
        .map(|id| id.to_lowercase())
        .collect()
}

/// Each process with a window on screen, and how many.
fn shown() -> BTreeMap<u32, u32> {
    // SAFETY: the array, or null, is ours.
    let windows =
        items(unsafe { CGWindowListCopyWindowInfo(ON_SCREEN_ONLY | NO_DESKTOP_ELEMENTS, 0) });
    // SAFETY: constant strings of CoreGraphics.
    let (owner, layer) = unsafe { (kCGWindowOwnerPID, kCGWindowLayer) };
    let mut found = BTreeMap::new();
    for window in windows {
        let window = window.as_CFTypeRef() as CFDictionaryRef;
        // Layer 0 holds ordinary windows; menus, the Dock and overlays lie above it.
        if entry(window, layer).as_ref().and_then(number) != Some(0) {
            continue;
        }
        let pid = entry(window, owner)
            .as_ref()
            .and_then(number)
            .and_then(|pid| u32::try_from(pid).ok());
        if let Some(pid) = pid {
            *found.entry(pid).or_insert(0) += 1;
        }
    }
    found
}

/// The folder that holds the app's bundle, where another could be put in its place.
fn folder_of(exe: &Path) -> PathBuf {
    exe.ancestors()
        .find(|path| path.extension().is_some_and(|ext| ext == "app"))
        .unwrap_or(exe)
        .parent()
        .unwrap_or(exe)
        .to_path_buf()
}

fn facts(pid: u32, windows: u32, openers: &[String], process: Process) -> PcApp {
    let file = process
        .exe
        .file_name()
        .map(|name| name.to_string_lossy().into_owned())
        .unwrap_or_default();
    let signature = signature(pid);
    let verdict = judge(&file, signature.as_ref());
    let opens_links = signature
        .and_then(|signature| signature.identifier)
        .is_some_and(|id| openers.contains(&id.to_lowercase()));
    PcApp {
        name: file.clone(),
        original: Some(file),
        windows,
        elevation: process.elevation,
        // There is no accessibility role for a terminal; they are refused by identity.
        console: false,
        opens_links,
        loose: verdict.weak.then(|| folder_of(&process.exe)),
        refused: verdict.refused,
        id: PcAppId {
            pid,
            started: process.started,
            exe: process.exe,
            judged: verdict.judged,
        },
    }
}

fn trusted() -> Result<(), PcError> {
    // SAFETY: asks without prompting; only the user can change the answer.
    if unsafe { AXIsProcessTrusted() } != 0 {
        Ok(())
    } else {
        Err(PcError::Unavailable {
            why: NOT_TRUSTED.to_owned(),
        })
    }
}

/// The app as it is now, or `Gone` when the process is no longer the approved program.
fn same_app(app: &PcAppId) -> Result<PcApp, PcError> {
    trusted()?;
    let process = process(app.pid)
        .filter(|now| now.started == app.started && now.exe == app.exe)
        .ok_or(PcError::Gone)?;
    // A minimized app has no window on screen and has not closed.
    let windows = shown().get(&app.pid).copied().unwrap_or(0);
    let found = facts(app.pid, windows, &link_openers(), process);
    if found.id != *app {
        return Err(PcError::Gone);
    }
    Ok(found)
}

fn apps() -> Result<Vec<PcApp>, PcError> {
    trusted()?;
    let openers = link_openers();
    let end = Instant::now() + LIST_LIMIT;
    Ok(shown()
        .into_iter()
        .take(MAX_APPS)
        .take_while(|_| Instant::now() < end)
        .filter_map(|(pid, windows)| Some(facts(pid, windows, &openers, process(pid)?)))
        .collect())
}

fn start() -> Result<Reader<Elements>, PcError> {
    // SAFETY: creating the system-wide element, and setting the time limit of every message
    // this process sends through it.
    let system = owned(unsafe { AXUIElementCreateSystemWide() });
    if let Some(system) = system {
        // SAFETY: a live element.
        unsafe { AXUIElementSetMessagingTimeout(system.as_CFTypeRef(), MESSAGE_LIMIT) };
    }
    Ok(Reader::new(Elements))
}

pub(crate) struct MacPc {
    reader: Worker<Reader<Elements>>,
    epoch: Arc<AtomicU64>,
}

impl std::fmt::Debug for MacPc {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("MacPc")
    }
}

impl MacPc {
    pub(crate) fn new() -> Self {
        MacPc {
            reader: Worker::new(start),
            epoch: Arc::default(),
        }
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

impl PcDriver for MacPc {
    fn apps(&self) -> Result<Vec<PcApp>, PcError> {
        self.reader.call(READ_LIMIT, |_, _| apps())
    }

    fn app(&self, app: &PcAppId) -> Result<PcApp, PcError> {
        let app = app.clone();
        self.reader.call(STEP_LIMIT, move |_, _| same_app(&app))
    }

    fn read(&self, app: &PcAppId, find: Option<&str>) -> Result<PcTree, PcError> {
        let epoch = self.epoch.fetch_add(1, Ordering::SeqCst) + 1;
        let (app, find) = (app.clone(), find.map(str::to_owned));
        self.ending(self.reader.call(READ_LIMIT, move |reader, _| {
            same_app(&app)?;
            reader.read(&app, find.as_deref(), epoch)
        }))
    }

    fn look(&self, app: &PcAppId, at: PcRef) -> Result<PcLook, PcError> {
        let (app, epoch) = (app.clone(), self.epoch());
        self.ending(self.reader.call(STEP_LIMIT, move |reader, _| {
            same_app(&app)?;
            reader.look(&app, at, epoch)
        }))
    }

    fn act(&self, app: &PcAppId, step: &PcStep, seen: &PcControl) -> Result<(), PcError> {
        let (app, step, seen, epoch) = (app.clone(), step.clone(), seen.clone(), self.epoch());
        let live = Arc::clone(&self.epoch);
        self.ending(self.reader.call(STEP_LIMIT, move |reader, go| {
            reader.act(&app, &step, &seen, epoch, &|| {
                same_app(&app)?;
                go.act()?;
                if live.load(Ordering::SeqCst) == epoch {
                    Ok(())
                } else {
                    Err(PcError::Stale(step.at()))
                }
            })
        }))
    }

    fn person_is_in(&self, app: &PcAppId) -> Result<bool, PcError> {
        let pid = i32::try_from(app.pid).map_err(|_| PcError::Gone)?;
        self.reader.call(STEP_LIMIT, move |reader, _| {
            // SAFETY: creating an element for a process number; it is ours to release.
            let element =
                owned(unsafe { AXUIElementCreateApplication(pid) }).ok_or(PcError::Gone)?;
            let front = reader.ax.flag(&element, "AXFrontmost")?.unwrap_or(true);
            // SAFETY: asks how long ago any input came; no preconditions.
            let idle = unsafe { CGEventSourceSecondsSinceLastEventType(HID_STATE, ANY_INPUT) };
            Ok(front && idle < PERSON_SECONDS)
        })
    }

    fn language(&self) -> Option<String> {
        // SAFETY: the array, or null, is ours.
        items(unsafe { CFLocaleCopyPreferredLanguages() })
            .first()
            .and_then(string)
    }

    fn drop_refs(&self) {
        self.epoch.fetch_add(1, Ordering::SeqCst);
    }

    fn rest(&self) {
        self.drop_refs();
        self.reader.rest();
    }
}
