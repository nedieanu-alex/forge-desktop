//! Operating-system glue for console handling and background spawning.
//!
//! This is the only module in the workspace that allows `unsafe`. Reason: `AttachConsole`,
//! `GetStdHandle`, `SetStdHandle`, `SetHandleInformation`, `GetConsoleWindow`, `IsWindowVisible`
//! `ShellExecuteW` and `CreateFileW` have no safe `std` equivalent. Every unsafe block is one FFI call with
//! no pointer kept past the call. Each function has a `cfg(not(windows))` twin.
#![allow(unsafe_code)]

use std::ffi::{OsStr, OsString};
use std::fs::File;
use std::io;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::time::Duration;

/// `CREATE_NO_WINDOW`: the child owns a console with no window; console grandchildren
/// inherit that hidden console.
#[cfg(windows)]
pub const CHILD_CREATION_FLAGS: u32 = 0x0800_0000;
#[cfg(windows)]
pub const BACKGROUND_CREATION_FLAGS: u32 = CHILD_CREATION_FLAGS | 0x0000_0200;
/// `CREATE_BREAKAWAY_FROM_JOB`, tried first so the child outlives a parent job.
#[cfg(windows)]
const BREAKAWAY_FLAG: u32 = 0x0100_0000;

/// One spawn request for a process whose whole tree Forge owns. `env_removals` hides inherited
/// variables, then `env_overrides` overlays the result; unrelated variables stay inherited.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProcessSpec {
    pub program: OsString,
    pub args: Vec<OsString>,
    pub env_removals: Vec<OsString>,
    pub env_overrides: Vec<(OsString, OsString)>,
    pub cwd: PathBuf,
    pub stdin: StdioMode,
    pub stdout: StdioMode,
    pub stderr: StdioMode,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StdioMode {
    Null,
    Pipe,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ProcessExit {
    pub code: Option<i32>,
    pub signal: Option<i32>,
}

/// A running child whose descendants are contained in one OS-owned tree. Dropping this value
/// kills any tree members that are still running.
pub struct ContainedChild {
    #[cfg(windows)]
    inner: wintree::ContainedChild,
    #[cfg(unix)]
    inner: unixtree::ContainedChild,
}

impl ContainedChild {
    pub fn pid(&self) -> u32 {
        self.inner.pid()
    }

    pub fn take_stdin(&mut self) -> Option<File> {
        self.inner.take_stdin()
    }

    pub fn take_stdout(&mut self) -> Option<File> {
        self.inner.take_stdout()
    }

    pub fn take_stderr(&mut self) -> Option<File> {
        self.inner.take_stderr()
    }

    pub fn try_wait(&mut self) -> io::Result<Option<ProcessExit>> {
        self.inner.try_wait()
    }

    pub fn wait(&mut self) -> io::Result<ProcessExit> {
        self.inner.wait()
    }

    /// Terminate the whole tree. Windows terminates its job at once. Unix sends SIGTERM to the
    /// process group, waits up to `grace`, then sends SIGKILL. Repeating the call is a no-op.
    pub fn terminate_tree(&mut self, grace: Duration) -> io::Result<()> {
        self.inner.terminate_tree(grace)
    }
}

/// Spawn `spec` inside a new process tree Forge owns. Windows puts the child in a Job Object
/// at creation time. Unix puts it in a new process group. A spawn that cannot be contained is
/// an error and never falls back to an uncontained child.
pub fn spawn_in_process_tree(spec: &ProcessSpec) -> io::Result<ContainedChild> {
    #[cfg(windows)]
    {
        wintree::spawn(spec).map(|inner| ContainedChild { inner })
    }
    #[cfg(unix)]
    {
        unixtree::spawn(spec).map(|inner| ContainedChild { inner })
    }
}

/// A process-tree guard for a process spawned by a PTY library rather than by
/// [`spawn_in_process_tree`]. Dropping it kills the tree it still owns.
pub struct TreeGuard {
    #[cfg(windows)]
    inner: wintree::TreeGuard,
    #[cfg(unix)]
    inner: unixtree::TreeGuard,
}

impl TreeGuard {
    /// Running processes in the tree, including the adopted shell itself.
    pub fn active_processes(&self) -> u32 {
        self.inner.active_processes()
    }

    /// Terminate the adopted tree. Repeating the call is a no-op.
    pub fn terminate_tree(&mut self, grace: Duration) -> io::Result<()> {
        #[cfg(windows)]
        {
            let _ = grace;
            self.inner.terminate_tree()
        }
        #[cfg(unix)]
        {
            self.inner.terminate_tree(grace)
        }
    }
}

/// Adopt an already-started process into an OS-owned kill tree. Windows uses a
/// `KILL_ON_JOB_CLOSE` Job Object. Unix uses the PTY shell's process group.
pub fn adopt_into_job(pid: u32) -> io::Result<TreeGuard> {
    #[cfg(windows)]
    {
        wintree::adopt(pid).map(|inner| TreeGuard { inner })
    }
    #[cfg(unix)]
    {
        unixtree::adopt(pid).map(|inner| TreeGuard { inner })
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TerminalPtySize {
    pub rows: u16,
    pub cols: u16,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TerminalExit {
    pub code: u32,
    pub signal: Option<String>,
}

pub struct TerminalMaster {
    #[cfg(windows)]
    inner: wintree::TerminalMaster,
    #[cfg(unix)]
    inner: unixtree::TerminalMaster,
}

impl TerminalMaster {
    pub fn try_clone_reader(&self) -> io::Result<Box<dyn io::Read + Send>> {
        self.inner.try_clone_reader()
    }

    pub fn take_writer(&mut self) -> io::Result<Box<dyn io::Write + Send>> {
        self.inner.take_writer()
    }

    pub fn resize(&self, size: TerminalPtySize) -> io::Result<()> {
        self.inner.resize(size)
    }
}

pub struct TerminalChild {
    #[cfg(windows)]
    inner: wintree::TerminalChild,
    #[cfg(unix)]
    inner: unixtree::TerminalChild,
}

impl TerminalChild {
    pub fn process_id(&self) -> u32 {
        self.inner.process_id()
    }

    pub fn try_wait(&mut self) -> io::Result<Option<TerminalExit>> {
        self.inner.try_wait()
    }
}

pub struct SpawnedTerminal {
    master: TerminalMaster,
    child: TerminalChild,
    tree: TreeGuard,
}

impl SpawnedTerminal {
    pub fn into_parts(self) -> (TerminalMaster, TerminalChild, TreeGuard) {
        (self.master, self.child, self.tree)
    }
}

/// Spawn a shell inside a terminal PTY and inside its kill tree from process creation.
/// Windows uses one attribute list carrying both the ConPTY pseudoconsole and the
/// kill-on-close job. Unix uses the PTY shell's process group. A spawn that cannot be
/// contained is an error and never falls back to an uncontained child.
pub fn spawn_in_terminal_pty(
    spec: &ProcessSpec,
    size: TerminalPtySize,
) -> io::Result<SpawnedTerminal> {
    if size.rows == 0
        || size.cols == 0
        || size.rows > i16::MAX as u16
        || size.cols > i16::MAX as u16
    {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "terminal size must fit the operating-system console dimensions",
        ));
    }
    #[cfg(windows)]
    {
        let (master, child, tree) = wintree::spawn_terminal(spec, size)?;
        Ok(SpawnedTerminal {
            master: TerminalMaster { inner: master },
            child: TerminalChild { inner: child },
            tree: TreeGuard { inner: tree },
        })
    }
    #[cfg(unix)]
    {
        let (master, child, tree) = unixtree::spawn_terminal(spec, size)?;
        Ok(SpawnedTerminal {
            master: TerminalMaster { inner: master },
            child: TerminalChild { inner: child },
            tree: TreeGuard { inner: tree },
        })
    }
}

fn is_bare_name(program: &OsStr) -> bool {
    let separators: &[u8] = if cfg!(windows) { b"/\\:" } else { b"/" };
    let bytes = program.as_encoded_bytes();
    !bytes.is_empty() && !bytes.iter().any(|byte| separators.contains(byte))
}

#[cfg(windows)]
fn program_names(name: &OsStr, extensions: Option<&OsStr>) -> Vec<OsString> {
    const RUNNABLE: [&str; 4] = [".com", ".exe", ".bat", ".cmd"];
    let listed = extensions.map(|list| list.to_string_lossy().to_ascii_lowercase());
    let mut suffixes: Vec<&str> = listed
        .iter()
        .flat_map(|list| list.split(';'))
        .filter(|suffix| RUNNABLE.contains(suffix))
        .collect();
    if suffixes.is_empty() {
        suffixes = RUNNABLE.to_vec();
    }
    let mut names = Vec::new();
    if Path::new(name).extension().is_some() {
        names.push(name.to_os_string());
    }
    names.extend(suffixes.into_iter().map(|suffix| {
        let mut with_suffix = name.to_os_string();
        with_suffix.push(suffix);
        with_suffix
    }));
    names
}

#[cfg(not(windows))]
fn program_names(name: &OsStr, _extensions: Option<&OsStr>) -> Vec<OsString> {
    vec![name.to_os_string()]
}

#[cfg(windows)]
fn is_program(path: &Path) -> bool {
    std::fs::metadata(path)
        .or_else(|_| std::fs::symlink_metadata(path))
        .is_ok_and(|found| !found.is_dir())
}

#[cfg(unix)]
fn is_program(path: &Path) -> bool {
    use std::os::unix::fs::PermissionsExt;
    std::fs::metadata(path)
        .is_ok_and(|found| found.is_file() && found.permissions().mode() & 0o111 != 0)
}

pub fn resolve_program(
    name: &OsStr,
    search_path: Option<&OsStr>,
    extensions: Option<&OsStr>,
) -> io::Result<PathBuf> {
    let names = program_names(name, extensions);
    search_path
        .iter()
        .flat_map(|path| std::env::split_paths(path))
        .filter(|dir| dir.is_absolute())
        .flat_map(|dir| names.iter().map(move |name| dir.join(name)))
        .find(|candidate| is_program(candidate))
        .ok_or_else(|| {
            io::Error::new(
                io::ErrorKind::NotFound,
                format!("{} was not found on PATH", name.to_string_lossy()),
            )
        })
}

fn child_variable(spec: &ProcessSpec, name: &str) -> Option<OsString> {
    let same = |key: &OsString| {
        if cfg!(windows) {
            key.eq_ignore_ascii_case(name)
        } else {
            key == name
        }
    };
    if let Some((_, value)) = spec.env_overrides.iter().rev().find(|(key, _)| same(key)) {
        return Some(value.clone());
    }
    if spec.env_removals.iter().any(same) {
        return None;
    }
    std::env::var_os(name)
}

fn in_child_folder(spec: &ProcessSpec) -> io::Result<PathBuf> {
    let program = Path::new(&spec.program);
    let drive_relative = !program.has_root()
        && matches!(
            program.components().next(),
            Some(std::path::Component::Prefix(_))
        );
    if drive_relative {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "a program path with a drive needs a full path, such as C:\\folder\\tool.exe",
        ));
    }
    let path = std::path::absolute(spec.cwd.join(program))?;
    let found = program_names(path.as_os_str(), child_variable(spec, "PATHEXT").as_deref())
        .into_iter()
        .map(PathBuf::from)
        .find(|candidate| is_program(candidate));
    Ok(found.unwrap_or(path))
}

fn resolve_for_child(spec: &ProcessSpec) -> io::Result<Option<PathBuf>> {
    if spec.program.is_empty() {
        return Ok(None);
    }
    if !is_bare_name(&spec.program) {
        return in_child_folder(spec).map(Some);
    }
    resolve_program(
        &spec.program,
        child_variable(spec, "PATH").as_deref(),
        child_variable(spec, "PATHEXT").as_deref(),
    )
    .map(Some)
}

#[cfg(windows)]
fn is_batch_file(path: &Path) -> bool {
    let name = path.as_os_str().to_string_lossy().to_ascii_lowercase();
    let name = name.trim_end_matches(['.', ' ']);
    name.ends_with(".cmd") || name.ends_with(".bat")
}

#[cfg(windows)]
const NO_CWD_SEARCH: &str = "NoDefaultCurrentDirectoryInExePath";

pub(crate) fn command_for(program: &OsStr) -> Command {
    #[cfg(windows)]
    if !is_bare_name(program) && !Path::new(program).is_absolute() {
        return Command::new(nowhere().join("relative-program"));
    }
    if !is_bare_name(program) {
        return Command::new(program);
    }
    let found = resolve_program(
        program,
        std::env::var_os("PATH").as_deref(),
        std::env::var_os("PATHEXT").as_deref(),
    )
    .unwrap_or_else(|_| nowhere().join(program));
    #[cfg(windows)]
    {
        let mut command = Command::new(&found);
        if is_batch_file(&found) {
            command.env(NO_CWD_SEARCH, "1");
        }
        command
    }
    #[cfg(not(windows))]
    {
        Command::new(found)
    }
}

#[cfg(windows)]
fn nowhere() -> PathBuf {
    std::env::current_exe()
        .unwrap_or_else(|_| system_root().join("explorer.exe"))
        .join("not-on-PATH")
}

#[cfg(not(windows))]
fn nowhere() -> PathBuf {
    PathBuf::from("/nonexistent/not-on-PATH")
}

#[cfg(windows)]
fn system_root() -> PathBuf {
    PathBuf::from(std::env::var_os("SystemRoot").unwrap_or_else(|| OsString::from(r"C:\Windows")))
}

#[cfg(windows)]
pub fn explorer_program() -> PathBuf {
    system_root().join("explorer.exe")
}

/// Open a web page in the person's own browser. The caller has checked that it is one.
#[cfg(windows)]
pub fn open_web_page(url: &str) -> io::Result<()> {
    use windows_sys::Win32::UI::Shell::ShellExecuteW;
    use windows_sys::Win32::UI::WindowsAndMessaging::SW_SHOWNORMAL;

    let wide = |text: &str| -> Vec<u16> { text.encode_utf16().chain([0]).collect() };
    let (verb, url) = (wide("open"), wide(url));
    // SAFETY: both strings end in a zero and live past the call; the other pointers may be null.
    let code = unsafe {
        ShellExecuteW(
            std::ptr::null_mut(),
            verb.as_ptr(),
            url.as_ptr(),
            std::ptr::null(),
            std::ptr::null(),
            SW_SHOWNORMAL,
        )
    };
    if code as usize > 32 {
        Ok(())
    } else {
        Err(io::Error::other(format!(
            "Windows answered {}",
            code as usize
        )))
    }
}

/// Open a web page in the person's own browser. The caller has checked that it is one.
#[cfg(not(windows))]
pub fn open_web_page(url: &str) -> io::Result<()> {
    open_in_file_manager(Path::new(url))
}

/// Open one folder in the operating system's file manager and return immediately.
/// The path is supplied as one argv item; no shell is involved. Windows uses Explorer,
/// macOS uses `open`, and other Unix systems use `xdg-open`.
pub fn open_in_file_manager(path: &std::path::Path) -> io::Result<()> {
    #[cfg(windows)]
    let mut cmd = Command::new(explorer_program());
    #[cfg(target_os = "macos")]
    let mut cmd = Command::new("/usr/bin/open");
    #[cfg(all(unix, not(target_os = "macos")))]
    let mut cmd = Command::new("xdg-open");
    cmd.arg(path)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    hide_child_console(&mut cmd);
    cmd.spawn().map(|_| ())
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ConsoleState {
    Absent,
    Hidden,
    Visible,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FontSmoothing {
    Greyscale,
    SubpixelRgb,
    SubpixelBgr,
}

#[cfg(windows)]
pub fn font_smoothing() -> FontSmoothing {
    use windows_sys::Win32::UI::WindowsAndMessaging::{
        FE_FONTSMOOTHINGCLEARTYPE, FE_FONTSMOOTHINGORIENTATIONBGR, SPI_GETFONTSMOOTHING,
        SPI_GETFONTSMOOTHINGORIENTATION, SPI_GETFONTSMOOTHINGTYPE, SystemParametersInfoW,
    };
    let read = |action: u32| -> Option<u32> {
        let mut value = 0u32;
        // SAFETY: each of these actions writes one 32-bit value through the pointer, which is
        // valid for the call.
        let ok = unsafe { SystemParametersInfoW(action, 0, (&raw mut value).cast(), 0) };
        (ok != 0).then_some(value)
    };
    let clear_type = read(SPI_GETFONTSMOOTHING).is_some_and(|on| on != 0)
        && read(SPI_GETFONTSMOOTHINGTYPE) == Some(FE_FONTSMOOTHINGCLEARTYPE);
    if !clear_type {
        FontSmoothing::Greyscale
    } else if read(SPI_GETFONTSMOOTHINGORIENTATION) == Some(FE_FONTSMOOTHINGORIENTATIONBGR) {
        FontSmoothing::SubpixelBgr
    } else {
        FontSmoothing::SubpixelRgb
    }
}

#[cfg(windows)]
pub fn own_window_in_front() -> bool {
    use windows_sys::Win32::UI::WindowsAndMessaging::{
        GetForegroundWindow, GetWindowThreadProcessId,
    };
    let mut process = 0u32;
    // SAFETY: the handle may be null or stale, which the call accepts by leaving `process` at
    // zero; the pointer is valid for the call.
    unsafe { GetWindowThreadProcessId(GetForegroundWindow(), &raw mut process) };
    process == std::process::id()
}

#[cfg(not(windows))]
pub fn own_window_in_front() -> bool {
    false
}

#[cfg(not(windows))]
pub fn font_smoothing() -> FontSmoothing {
    FontSmoothing::Greyscale
}

#[cfg(windows)]
pub fn keep_drawing_inside_window(hwnd: isize) -> io::Result<()> {
    use windows_sys::Win32::Foundation::{HWND, LPARAM, LRESULT, WPARAM};
    use windows_sys::Win32::UI::Shell::{DefSubclassProc, RemoveWindowSubclass, SetWindowSubclass};
    use windows_sys::Win32::UI::WindowsAndMessaging::{
        NCCALCSIZE_PARAMS, SWP_FRAMECHANGED, SWP_NOACTIVATE, SWP_NOMOVE, SWP_NOSIZE, SWP_NOZORDER,
        SetWindowPos, WM_NCCALCSIZE, WM_NCDESTROY,
    };
    const ID: usize = 0x466f_7267;

    unsafe extern "system" fn proc(
        hwnd: HWND,
        message: u32,
        wparam: WPARAM,
        lparam: LPARAM,
        _id: usize,
        _data: usize,
    ) -> LRESULT {
        if message == WM_NCCALCSIZE && wparam != 0 {
            let params = lparam as *mut NCCALCSIZE_PARAMS;
            // SAFETY: with a non-zero wparam Windows passes a valid, writable NCCALCSIZE_PARAMS
            // for the length of this message, and nothing else uses it meanwhile.
            return unsafe {
                let window_bottom = (*params).rgrc[0].bottom;
                let result = DefSubclassProc(hwnd, message, wparam, lparam);
                (*params).rgrc[0].bottom = (*params).rgrc[0].bottom.min(window_bottom);
                result
            };
        }
        // SAFETY: the arguments are the ones Windows gave this window, passed on unchanged; the
        // subclass is removed with the same procedure and id it was installed with.
        unsafe {
            if message == WM_NCDESTROY {
                RemoveWindowSubclass(hwnd, Some(proc), ID);
            }
            DefSubclassProc(hwnd, message, wparam, lparam)
        }
    }

    let hwnd = hwnd as HWND;
    // SAFETY: `proc` is a static function that stays valid, and both calls check the handle and
    // report failure through their return value.
    unsafe {
        if SetWindowSubclass(hwnd, Some(proc), ID, 0) == 0 {
            return Err(io::Error::other(
                "Windows refused to hook the window; call this on the thread that made it",
            ));
        }
        let flags = SWP_FRAMECHANGED | SWP_NOMOVE | SWP_NOSIZE | SWP_NOZORDER | SWP_NOACTIVATE;
        if SetWindowPos(hwnd, std::ptr::null_mut(), 0, 0, 0, 0, flags) == 0 {
            return Err(io::Error::last_os_error());
        }
    }
    Ok(())
}

/// The console state of the current process. Non-Windows: always `Absent`.
pub fn console_state() -> ConsoleState {
    #[cfg(windows)]
    {
        use windows_sys::Win32::System::Console::GetConsoleWindow;
        use windows_sys::Win32::UI::WindowsAndMessaging::IsWindowVisible;
        // SAFETY: both calls take and return plain handles and touch no memory of ours.
        unsafe {
            let hwnd = GetConsoleWindow();
            if hwnd.is_null() {
                ConsoleState::Absent
            } else if IsWindowVisible(hwnd) != 0 {
                ConsoleState::Visible
            } else {
                ConsoleState::Hidden
            }
        }
    }
    #[cfg(not(windows))]
    {
        ConsoleState::Absent
    }
}

/// For CLI subcommands of the GUI-subsystem exe: if stdout is not already valid
/// (redirected or piped), attach to the parent's console and point stdout/stderr at it.
/// Returns whether output can reach the user. Non-Windows: `true`, nothing to do.
/// The UI and the daemon must never call this.
pub fn attach_parent_console_for_cli() -> bool {
    #[cfg(windows)]
    {
        windows_attach()
    }
    #[cfg(not(windows))]
    {
        true
    }
}

#[cfg(windows)]
fn windows_attach() -> bool {
    use windows_sys::Win32::Foundation::{GENERIC_WRITE, INVALID_HANDLE_VALUE};
    use windows_sys::Win32::Storage::FileSystem::{
        CreateFileW, FILE_SHARE_READ, FILE_SHARE_WRITE, OPEN_EXISTING,
    };
    use windows_sys::Win32::System::Console::{
        ATTACH_PARENT_PROCESS, AttachConsole, GetStdHandle, STD_ERROR_HANDLE, STD_OUTPUT_HANDLE,
        SetStdHandle,
    };

    fn valid(h: windows_sys::Win32::Foundation::HANDLE) -> bool {
        !h.is_null() && h != INVALID_HANDLE_VALUE
    }

    // SAFETY: GetStdHandle only reads process state.
    let stdout_ok = unsafe { valid(GetStdHandle(STD_OUTPUT_HANDLE)) };
    if stdout_ok {
        return true;
    }
    // SAFETY: AttachConsole takes a plain process id constant.
    if unsafe { AttachConsole(ATTACH_PARENT_PROCESS) } == 0 {
        return false;
    }
    let name: Vec<u16> = "CONOUT$\0".encode_utf16().collect();
    // SAFETY: `name` is a NUL-terminated UTF-16 string alive for the call; the security
    // pointer and template handle are null, which CreateFileW allows.
    let out = unsafe {
        CreateFileW(
            name.as_ptr(),
            GENERIC_WRITE,
            FILE_SHARE_READ | FILE_SHARE_WRITE,
            std::ptr::null(),
            OPEN_EXISTING,
            0,
            std::ptr::null_mut(),
        )
    };
    if !valid(out) {
        return false;
    }
    // SAFETY: `out` is a valid console output handle we just opened; it lives for the process.
    unsafe {
        SetStdHandle(STD_OUTPUT_HANDLE, out);
        if !valid(GetStdHandle(STD_ERROR_HANDLE)) {
            SetStdHandle(STD_ERROR_HANDLE, out);
        }
    }
    true
}

/// Make a child hidden-console on Windows (`CREATE_NO_WINDOW`); no-op elsewhere.
/// `Command::creation_flags` replaces earlier flags, so call this last, or use `ProcessFence`.
pub fn hide_child_console(cmd: &mut Command) {
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        cmd.creation_flags(CHILD_CREATION_FLAGS);
    }
    #[cfg(not(windows))]
    {
        let _ = cmd;
    }
}

pub fn spawn_background_program<I, S>(program: &Path, args: I) -> io::Result<Child>
where
    I: IntoIterator<Item = S>,
    S: AsRef<std::ffi::OsStr>,
{
    let mut cmd = Command::new(program);
    cmd.args(args);
    spawn_background(&mut cmd)
}

/// Spawn a long-lived background process that outlives the caller: no window, own process
/// group, stdio null, and the caller's own std handles made non-inheritable first (otherwise a
/// reader of the caller's stdout would wait for the child to exit).
/// Windows tries `CREATE_BREAKAWAY_FROM_JOB` first and retries without it if the job forbids it.
pub fn spawn_background(cmd: &mut Command) -> io::Result<Child> {
    cmd.stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        make_std_handles_non_inheritable();
        cmd.creation_flags(BACKGROUND_CREATION_FLAGS | BREAKAWAY_FLAG);
        match cmd.spawn() {
            Ok(child) => Ok(child),
            Err(err) if err.kind() == io::ErrorKind::PermissionDenied => {
                cmd.creation_flags(BACKGROUND_CREATION_FLAGS);
                cmd.spawn()
            }
            Err(err) => Err(err),
        }
    }
    #[cfg(unix)]
    {
        use std::os::unix::process::CommandExt;
        cmd.process_group(0);
        cmd.spawn()
    }
    #[cfg(not(any(windows, unix)))]
    {
        cmd.spawn()
    }
}

#[cfg(windows)]
fn make_std_handles_non_inheritable() {
    use windows_sys::Win32::Foundation::{
        HANDLE_FLAG_INHERIT, INVALID_HANDLE_VALUE, SetHandleInformation,
    };
    use windows_sys::Win32::System::Console::{
        GetStdHandle, STD_ERROR_HANDLE, STD_INPUT_HANDLE, STD_OUTPUT_HANDLE,
    };
    for which in [STD_INPUT_HANDLE, STD_OUTPUT_HANDLE, STD_ERROR_HANDLE] {
        // SAFETY: plain handle queries/flag changes; an invalid handle just makes the call fail.
        unsafe {
            let h = GetStdHandle(which);
            if !h.is_null() && h != INVALID_HANDLE_VALUE {
                SetHandleInformation(h, HANDLE_FLAG_INHERIT, 0);
            }
        }
    }
}

/// Make `dir` private to the current user: mode 0700 on Unix; on Windows a protected DACL
/// (no inherited entries) that grants full control to the current user's SID only, inherited by
/// files and folders created inside.
pub fn restrict_to_owner(dir: &std::path::Path) -> io::Result<()> {
    #[cfg(windows)]
    {
        winsec::restrict_to_owner(dir)
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(dir, std::fs::Permissions::from_mode(0o700))
    }
    #[cfg(not(any(windows, unix)))]
    {
        let _ = dir;
        Ok(())
    }
}

pub fn restrict_if_shared(dir: &Path) -> io::Result<bool> {
    #[cfg(windows)]
    let private = dacl_sids(dir)? == [current_user_sid()?];
    #[cfg(unix)]
    let private = {
        use std::os::unix::fs::PermissionsExt;
        std::fs::metadata(dir)?.permissions().mode() & 0o077 == 0
    };
    #[cfg(not(any(windows, unix)))]
    let private = true;
    if !private {
        restrict_to_owner(dir)?;
    }
    Ok(!private)
}

/// Bytes available to the current user on the filesystem containing `path`.
pub fn available_space(path: &Path) -> io::Result<u64> {
    #[cfg(windows)]
    {
        use std::os::windows::ffi::OsStrExt;

        use windows_sys::Win32::Storage::FileSystem::GetDiskFreeSpaceExW;

        let mut wide: Vec<u16> = path.as_os_str().encode_wide().collect();
        if wide.contains(&0) {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "path must not contain NUL",
            ));
        }
        wide.push(0);
        let mut free = 0u64;
        // SAFETY: `wide` is NUL-terminated and alive for the call; `free` is valid writable
        // memory and the total-size out-pointers may be null.
        let ok = unsafe {
            GetDiskFreeSpaceExW(
                wide.as_ptr(),
                &mut free,
                std::ptr::null_mut(),
                std::ptr::null_mut(),
            )
        };
        if ok == 0 {
            return Err(io::Error::last_os_error());
        }
        Ok(free)
    }
    #[cfg(unix)]
    {
        use std::ffi::CString;
        use std::os::unix::ffi::OsStrExt;

        let c_path = CString::new(path.as_os_str().as_bytes()).map_err(|_| {
            io::Error::new(io::ErrorKind::InvalidInput, "path must not contain NUL")
        })?;
        // SAFETY: statvfs is plain data with no ownership invariants, so zero initialization is
        // valid; the struct remains valid writable memory for the call.
        let mut stats = unsafe { std::mem::zeroed::<libc::statvfs>() };
        // SAFETY: both pointers are valid for the call and no memory is kept afterwards.
        if unsafe { libc::statvfs(c_path.as_ptr(), &mut stats) } != 0 {
            return Err(io::Error::last_os_error());
        }
        let bytes = u128::from(stats.f_bavail) * u128::from(stats.f_frsize);
        Ok(u64::try_from(bytes).unwrap_or(u64::MAX))
    }
    #[cfg(not(any(windows, unix)))]
    {
        let _ = path;
        Err(io::Error::new(
            io::ErrorKind::Unsupported,
            "available disk space is not implemented on this platform",
        ))
    }
}

/// The operating system's per-user application-data folder, without Forge's own folder name.
/// Windows asks the shell for `FOLDERID_LocalAppData`. macOS uses the system account database
/// for the user's home and its standard `Library/Application Support` location.
pub fn local_app_data_dir() -> io::Result<PathBuf> {
    #[cfg(windows)]
    {
        use std::os::windows::ffi::OsStringExt;

        use windows_sys::Win32::System::Com::CoTaskMemFree;
        use windows_sys::Win32::UI::Shell::{FOLDERID_LocalAppData, SHGetKnownFolderPath};

        let mut raw: windows_sys::core::PWSTR = std::ptr::null_mut();
        // SAFETY: `raw` is valid writable memory for the output pointer. The GUID and the
        // empty token handle are plain input values. On success the returned buffer is owned
        // by us, is NUL-terminated, and is released with CoTaskMemFree below.
        let result = unsafe {
            SHGetKnownFolderPath(&FOLDERID_LocalAppData, 0, std::ptr::null_mut(), &mut raw)
        };
        if result != 0 {
            return Err(io::Error::other(format!(
                "SHGetKnownFolderPath failed: HRESULT {result:#x}"
            )));
        }
        if raw.is_null() {
            return Err(io::Error::new(
                io::ErrorKind::NotFound,
                "the shell returned no LocalAppData path",
            ));
        }
        // SAFETY: `raw` is the NUL-terminated buffer documented above; the loop stops at its
        // terminator, so the slice stays inside the allocation.
        let len = unsafe {
            let mut len = 0usize;
            while *raw.add(len) != 0 {
                len += 1;
            }
            len
        };
        if len == 0 {
            // SAFETY: `raw` is a valid COM allocation returned above.
            unsafe { CoTaskMemFree(raw as *const std::ffi::c_void) };
            return Err(io::Error::new(
                io::ErrorKind::NotFound,
                "the shell returned an empty LocalAppData path",
            ));
        }
        // SAFETY: `len` is the exact number of UTF-16 units before the terminator.
        let wide = unsafe { std::slice::from_raw_parts(raw, len) };
        let path = PathBuf::from(OsString::from_wide(wide));
        // SAFETY: `raw` is a valid COM allocation returned above and is released once.
        unsafe { CoTaskMemFree(raw as *const std::ffi::c_void) };
        Ok(path)
    }
    #[cfg(target_os = "macos")]
    {
        use std::os::unix::ffi::OsStrExt;

        // SAFETY: getpwuid returns a pointer to static password-database storage owned by the
        // C library. We only copy its pw_dir bytes during this call and keep no pointer.
        let passwd = unsafe { libc::getpwuid(libc::getuid()) };
        if passwd.is_null() {
            return Err(io::Error::new(
                io::ErrorKind::NotFound,
                "the system has no passwd entry for the current user",
            ));
        }
        // SAFETY: `passwd` is valid as documented above.
        let home = unsafe { (*passwd).pw_dir };
        if home.is_null() {
            return Err(io::Error::new(
                io::ErrorKind::NotFound,
                "the current user has no home folder",
            ));
        }
        // SAFETY: pw_dir is documented as a NUL-terminated string owned by the C library.
        let bytes = unsafe { std::ffi::CStr::from_ptr(home) }.to_bytes();
        if bytes.is_empty() {
            return Err(io::Error::new(
                io::ErrorKind::NotFound,
                "the current user's home folder is empty",
            ));
        }
        let mut path = PathBuf::from(std::ffi::OsStr::from_bytes(bytes));
        path.push("Library");
        path.push("Application Support");
        Ok(path)
    }
    #[cfg(not(any(windows, target_os = "macos")))]
    {
        crate::xdg::data_home().ok_or_else(|| {
            io::Error::new(
                io::ErrorKind::NotFound,
                "the current user has no home folder",
            )
        })
    }
}

/// Whether a process with this id is still running (an inaccessible process counts as running).
pub fn process_alive(pid: u32) -> bool {
    #[cfg(windows)]
    {
        winsec::process_alive(pid)
    }
    #[cfg(unix)]
    {
        // SAFETY: signal 0 performs only the process-existence check; pid is scalar input and
        // no memory is passed or kept.
        let result = unsafe { libc::kill(pid as i32, 0) };
        if result == 0 {
            return true;
        }
        io::Error::last_os_error().raw_os_error() != Some(libc::ESRCH)
    }
    #[cfg(not(any(windows, unix)))]
    {
        let _ = pid;
        false
    }
}

pub fn webview2_version() -> Option<String> {
    #[cfg(windows)]
    {
        winreg::webview2_version()
    }
    #[cfg(target_os = "macos")]
    {
        Some("system WKWebView".to_owned())
    }
    #[cfg(not(any(windows, target_os = "macos")))]
    {
        [
            "/usr/lib/x86_64-linux-gnu/libwebkit2gtk-4.1.so.0",
            "/usr/lib64/libwebkit2gtk-4.1.so.0",
            "/usr/lib/libwebkit2gtk-4.1.so.0",
        ]
        .iter()
        .any(|library| Path::new(library).exists())
        .then(|| "system WebKitGTK".to_owned())
    }
}

pub fn forge_install_location() -> Option<PathBuf> {
    #[cfg(windows)]
    {
        winreg::forge_install_location()
    }
    #[cfg(not(windows))]
    {
        None
    }
}

#[cfg(windows)]
const RUN_KEY: &str = "Software\\Microsoft\\Windows\\CurrentVersion\\Run";

pub fn run_entry(name: &str) -> Option<String> {
    #[cfg(windows)]
    {
        winreg::read_string(
            windows_sys::Win32::System::Registry::HKEY_CURRENT_USER,
            RUN_KEY,
            name,
        )
    }
    #[cfg(not(windows))]
    {
        let _ = name;
        None
    }
}

pub fn set_run_entry(name: &str, command: &str) -> io::Result<()> {
    #[cfg(windows)]
    {
        winreg::set_string(
            windows_sys::Win32::System::Registry::HKEY_CURRENT_USER,
            RUN_KEY,
            name,
            command,
        )
    }
    #[cfg(not(windows))]
    {
        let _ = (name, command);
        Err(io::Error::from(io::ErrorKind::Unsupported))
    }
}

pub fn remove_run_entry(name: &str) -> io::Result<()> {
    #[cfg(windows)]
    {
        winreg::delete_value(
            windows_sys::Win32::System::Registry::HKEY_CURRENT_USER,
            RUN_KEY,
            name,
        )
    }
    #[cfg(not(windows))]
    {
        let _ = name;
        Ok(())
    }
}

pub fn home_dir() -> Option<PathBuf> {
    #[cfg(windows)]
    let var = std::env::var_os("USERPROFILE");
    #[cfg(not(windows))]
    let var = std::env::var_os("HOME");
    let path = PathBuf::from(var?);
    (path.is_absolute() && path.parent().is_some()).then_some(path)
}

fn search_path_key(dir: &Path) -> String {
    let text = dir.to_string_lossy();
    let trimmed = text.trim_end_matches(['/', '\\']);
    if cfg!(windows) {
        trimmed.to_ascii_lowercase()
    } else {
        trimmed.to_owned()
    }
}

pub fn compose_search_path(
    process_path: &std::ffi::OsStr,
    extra_paths: &[OsString],
    candidates: &[PathBuf],
    exists: &dyn Fn(&Path) -> bool,
) -> OsString {
    let mut seen = std::collections::HashSet::new();
    let mut dirs: Vec<PathBuf> = Vec::new();
    for dir in std::env::split_paths(process_path) {
        if dir.as_os_str().is_empty() {
            continue;
        }
        seen.insert(search_path_key(&dir));
        dirs.push(dir);
    }
    let extras = extra_paths
        .iter()
        .flat_map(|path| std::env::split_paths(path).collect::<Vec<_>>());
    for dir in extras.chain(candidates.iter().cloned()) {
        if dir.as_os_str().is_empty() || !exists(&dir) {
            continue;
        }
        if seen.insert(search_path_key(&dir)) {
            dirs.push(dir);
        }
    }
    std::env::join_paths(dirs).unwrap_or_else(|_| process_path.to_owned())
}

#[cfg(windows)]
fn saved_search_paths() -> Vec<OsString> {
    use windows_sys::Win32::System::Registry::{HKEY_CURRENT_USER, HKEY_LOCAL_MACHINE};
    let user = winreg::read_expanded(HKEY_CURRENT_USER, "Environment", "Path");
    let machine = winreg::read_expanded(
        HKEY_LOCAL_MACHINE,
        "SYSTEM\\CurrentControlSet\\Control\\Session Manager\\Environment",
        "Path",
    );
    [user, machine]
        .into_iter()
        .flatten()
        .map(OsString::from)
        .collect()
}

#[cfg(not(windows))]
fn saved_search_paths() -> Vec<OsString> {
    Vec::new()
}

fn tool_folders() -> Vec<PathBuf> {
    let mut folders = Vec::new();
    #[cfg(windows)]
    {
        let var = |name: &str| std::env::var_os(name).map(PathBuf::from);
        if let Some(home) = var("USERPROFILE") {
            folders.push(home.join(".local").join("bin"));
        }
        if let Some(roaming) = var("APPDATA") {
            folders.push(roaming.join("npm"));
        }
        if let Some(home) = var("USERPROFILE") {
            folders.push(home.join(".bun").join("bin"));
            folders.push(home.join(".cargo").join("bin"));
            folders.push(home.join(".deno").join("bin"));
            folders.push(home.join("scoop").join("shims"));
        }
        if let Some(local) = var("LOCALAPPDATA") {
            folders.push(local.join("Microsoft").join("WinGet").join("Links"));
            folders.push(local.join("pnpm"));
        }
    }
    #[cfg(not(windows))]
    {
        folders.push(PathBuf::from("/opt/homebrew/bin"));
        folders.push(PathBuf::from("/usr/local/bin"));
        if let Some(home) = home_dir() {
            for tail in [
                ".local/bin",
                ".npm-global/bin",
                ".bun/bin",
                ".cargo/bin",
                ".deno/bin",
                ".volta/bin",
                ".asdf/shims",
                ".local/share/mise/shims",
            ] {
                folders.push(home.join(tail));
            }
        }
    }
    folders
}

/// A program started from a Dock or an application menu has not run the user's shell start files,
/// which is where nvm, fnm and the other tool managers add their folders.
#[cfg(any(target_os = "macos", target_os = "linux"))]
pub fn adopt_login_shell_path() -> bool {
    let current = std::env::var_os("PATH").unwrap_or_default();
    #[cfg(target_os = "macos")]
    if !is_finder_path(&current) {
        return false;
    }
    let shell = std::env::var_os("SHELL")
        .map(PathBuf::from)
        .filter(|shell| shell.is_absolute() && shell.is_file())
        .unwrap_or_else(|| PathBuf::from(FALLBACK_SHELL));
    let found = shell_paths(&shell, &[], Duration::from_secs(5));
    let (first, rest) = found
        .split_first()
        .map_or_else(Default::default, |(first, rest)| {
            (first.clone(), rest.to_vec())
        });
    let mut extra = rest;
    extra.push(current.clone());
    let full = compose_search_path(&first, &extra, &tool_folders(), &|dir| dir.is_dir());
    if full == current {
        return false;
    }
    // SAFETY: the caller runs this before the process starts a thread.
    unsafe { std::env::set_var("PATH", full) };
    true
}

#[cfg(not(any(target_os = "macos", target_os = "linux")))]
pub fn adopt_login_shell_path() -> bool {
    false
}

#[cfg(target_os = "macos")]
const FALLBACK_SHELL: &str = "/bin/zsh";
#[cfg(target_os = "linux")]
const FALLBACK_SHELL: &str = "/bin/bash";

/// What the shell's `PATH` is for a login, and on Linux also for a new terminal: terminals there
/// start bash without `-l`, and a `.bash_profile` need not read `.bashrc`.
#[cfg(unix)]
fn shell_paths(shell: &Path, envs: &[(&str, &OsStr)], limit: Duration) -> Vec<OsString> {
    let mut ways: Vec<&[&str]> = vec![&["-i", "-l", "-c"]];
    if cfg!(target_os = "linux") && shell.file_name().is_some_and(|name| name == "bash") {
        ways.push(&["-i", "-c"]);
    }
    ways.into_iter()
        .filter_map(|flags| ask_shell_path(shell, flags, envs, limit))
        .collect()
}

#[cfg(unix)]
fn ask_shell_path(
    shell: &Path,
    flags: &[&str],
    envs: &[(&str, &OsStr)],
    limit: Duration,
) -> Option<OsString> {
    use std::io::Read as _;
    use std::os::fd::AsRawFd as _;
    use std::os::unix::process::CommandExt as _;
    const KEPT: usize = 256 * 1024;

    let mut command = Command::new(shell);
    command
        .args(flags)
        .arg(format!(
            "/usr/bin/printf '\\n{SHELL_PATH_MARK}=%s\\n' \"$PATH\""
        ))
        .envs(envs.iter().copied())
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null());
    if let Some(home) = home_dir() {
        command.current_dir(home);
    }
    // A session of its own: an interactive shell with a terminal it may not use stops itself.
    // SAFETY: `setsid` is async-signal-safe.
    unsafe {
        command.pre_exec(|| {
            libc::setsid();
            Ok(())
        });
    }
    let mut child = command.spawn().ok()?;
    let mut stdout = child.stdout.take()?;
    // A start file can leave a job behind that keeps the pipe open, so reading must never wait.
    // SAFETY: the descriptor belongs to `stdout`, which outlives both calls.
    unsafe {
        let fd = stdout.as_raw_fd();
        let flags = libc::fcntl(fd, libc::F_GETFL);
        if flags == -1 || libc::fcntl(fd, libc::F_SETFL, flags | libc::O_NONBLOCK) == -1 {
            let _ = child.kill();
            let _ = child.wait();
            return None;
        }
    }
    let deadline = std::time::Instant::now() + limit;
    let mut output = Vec::new();
    let mut chunk = [0; 4096];
    loop {
        let ended = !matches!(child.try_wait(), Ok(None));
        while std::time::Instant::now() < deadline {
            match stdout.read(&mut chunk) {
                Ok(0) => break,
                Ok(count) => {
                    output.extend_from_slice(&chunk[..count]);
                    let over = output.len().saturating_sub(KEPT);
                    output.drain(..over);
                }
                Err(error) if error.kind() == io::ErrorKind::Interrupted => {}
                Err(_) => break,
            }
        }
        if ended || std::time::Instant::now() >= deadline {
            break;
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    if let Ok(group) = i32::try_from(child.id()) {
        // SAFETY: the group is the one the child made above.
        unsafe { libc::kill(-group, libc::SIGKILL) };
    }
    let _ = child.wait();
    parse_shell_path(&String::from_utf8_lossy(&output))
}

#[cfg(any(unix, test))]
const SHELL_PATH_MARK: &str = "__forge_path__";

#[cfg(any(target_os = "macos", test))]
fn is_finder_path(path: &OsStr) -> bool {
    const SYSTEM: [&str; 5] = ["/usr/bin", "/bin", "/usr/sbin", "/sbin", "/usr/local/bin"];
    path.to_string_lossy()
        .split(':')
        .all(|dir| dir.is_empty() || SYSTEM.contains(&dir))
}

#[cfg(any(unix, test))]
fn parse_shell_path(output: &str) -> Option<OsString> {
    let (_, rest) = output.rsplit_once(&format!("{SHELL_PATH_MARK}="))?;
    let path = rest.lines().next()?.trim();
    path.split(':')
        .any(|dir| dir.starts_with('/'))
        .then(|| OsString::from(path))
}

/// Calls `ended` once when the system asks this process to end: `SIGTERM`, `SIGHUP` (logout) or
/// `SIGINT`. The same signal a second time ends the process at once. A signal the parent told us
/// to ignore stays ignored. Windows has no signals and reports `false`.
pub fn on_end_signal(ended: impl FnOnce() + Send + 'static) -> bool {
    #[cfg(unix)]
    {
        signals::watch(Box::new(ended))
    }
    #[cfg(not(unix))]
    {
        drop(ended);
        false
    }
}

#[cfg(unix)]
mod signals {
    #![allow(unsafe_code)]

    use std::fs::File;
    use std::io::Read as _;
    use std::os::fd::FromRawFd as _;
    use std::sync::atomic::{AtomicI32, Ordering};

    static WRITE: AtomicI32 = AtomicI32::new(-1);

    extern "C" fn note(_signal: libc::c_int) {
        let byte = 1_u8;
        // SAFETY: `write` is async-signal-safe and the descriptor stays open for good.
        unsafe { libc::write(WRITE.load(Ordering::SeqCst), (&raw const byte).cast(), 1) };
    }

    pub(super) fn watch(ended: Box<dyn FnOnce() + Send>) -> bool {
        let mut ends = [0; 2];
        // SAFETY: `ends` has room for the two descriptors, which this function then owns.
        if unsafe { libc::pipe(ends.as_mut_ptr()) } != 0 {
            return false;
        }
        for end in ends {
            // SAFETY: a descriptor made just above.
            unsafe { libc::fcntl(end, libc::F_SETFD, libc::FD_CLOEXEC) };
        }
        // SAFETY: the read end has no other owner.
        let mut read = unsafe { File::from_raw_fd(ends[0]) };
        WRITE.store(ends[1], Ordering::SeqCst);
        let waiting = std::thread::Builder::new()
            .name("forge-end-signal".into())
            .spawn(move || {
                if read.read_exact(&mut [0]).is_ok() {
                    ended();
                }
            });
        if waiting.is_err() {
            return false;
        }
        for signal in [libc::SIGTERM, libc::SIGHUP, libc::SIGINT] {
            // SAFETY: zeroed is a valid `sigaction`; the handler only calls `write`.
            unsafe {
                let mut before: libc::sigaction = std::mem::zeroed();
                libc::sigaction(signal, std::ptr::null(), &mut before);
                if before.sa_sigaction == libc::SIG_IGN {
                    continue;
                }
                let mut action: libc::sigaction = std::mem::zeroed();
                action.sa_sigaction = note as *const () as libc::sighandler_t;
                action.sa_flags = libc::SA_RESTART | libc::SA_RESETHAND;
                libc::sigemptyset(&mut action.sa_mask);
                libc::sigaction(signal, &action, std::ptr::null_mut());
            }
        }
        true
    }
}

pub fn cli_search_path() -> OsString {
    let process = std::env::var_os("PATH").unwrap_or_default();
    compose_search_path(&process, &saved_search_paths(), &tool_folders(), &|dir| {
        dir.is_dir()
    })
}

pub fn move_to_trash(path: &Path) -> io::Result<()> {
    #[cfg(windows)]
    {
        winbin::recycle(path)
    }
    #[cfg(target_os = "macos")]
    {
        let home = home_dir().ok_or_else(|| {
            io::Error::new(
                io::ErrorKind::Unsupported,
                "the user's home folder is unknown",
            )
        })?;
        move_into_trash_folder(path, &home.join(".Trash"))
    }
    #[cfg(not(any(windows, target_os = "macos")))]
    {
        crate::xdg::move_to_trash(path)
    }
}

pub fn move_into_trash_folder(path: &Path, trash: &Path) -> io::Result<()> {
    let name = path
        .file_name()
        .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, "the path has no file name"))?;
    std::fs::create_dir_all(trash)?;
    let mut target = trash.join(name);
    let mut copy = 1u32;
    while std::fs::symlink_metadata(&target).is_ok() {
        copy += 1;
        let mut numbered = OsString::from(name);
        numbered.push(format!(" {copy}"));
        target = trash.join(numbered);
    }
    std::fs::rename(path, &target).map_err(|err| match err.kind() {
        io::ErrorKind::CrossesDevices | io::ErrorKind::Unsupported => io::Error::new(
            io::ErrorKind::Unsupported,
            "the file is on another volume than the trash",
        ),
        _ => err,
    })
}

#[cfg(windows)]
mod winbin {
    use std::ffi::OsString;
    use std::io;
    use std::os::windows::ffi::OsStrExt;
    use std::path::{Component, Path, PathBuf, Prefix};

    use windows_sys::Win32::Storage::FileSystem::GetDriveTypeW;
    use windows_sys::Win32::UI::Shell::{
        FO_DELETE, FOF_ALLOWUNDO, FOF_NOCONFIRMATION, FOF_NOERRORUI, FOF_SILENT,
        FOF_WANTNUKEWARNING, SHFILEOPSTRUCTW, SHFileOperationW,
    };

    const DRIVE_FIXED: u32 = 3;
    const SHELL_PATH_LIMIT: usize = 259;
    const SHARING_VIOLATION: i32 = 32;
    const LOCK_VIOLATION: i32 = 33;
    const ACCESS_DENIED: i32 = 5;

    fn unsupported(why: &str) -> io::Error {
        io::Error::new(io::ErrorKind::Unsupported, why.to_owned())
    }

    fn drive_of(path: &Path) -> io::Result<Vec<u16>> {
        let letter = match path.components().next() {
            Some(Component::Prefix(prefix)) => match prefix.kind() {
                Prefix::Disk(letter) | Prefix::VerbatimDisk(letter) => letter,
                _ => return Err(unsupported("the file is on a network location")),
            },
            _ => return Err(unsupported("the path has no drive")),
        };
        let root = format!("{}:\\", char::from(letter));
        Ok(OsString::from(root).encode_wide().chain([0]).collect())
    }

    fn shell_form(path: &Path) -> io::Result<PathBuf> {
        if !path.is_absolute() {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "the Recycle Bin needs a full path",
            ));
        }
        let text = path.to_string_lossy();
        let plain = text.strip_prefix(r"\\?\").unwrap_or(&text);
        if plain.starts_with("UNC\\") {
            return Err(unsupported("the file is on a network location"));
        }
        Ok(PathBuf::from(plain))
    }

    pub(super) fn recycle(path: &Path) -> io::Result<()> {
        let target = shell_form(path)?;
        if target.as_os_str().len() > SHELL_PATH_LIMIT {
            return Err(unsupported("the path is too long for the Recycle Bin"));
        }
        let root = drive_of(&target)?;
        if unsafe { GetDriveTypeW(root.as_ptr()) } != DRIVE_FIXED {
            return Err(unsupported("this drive has no Recycle Bin"));
        }
        let from: Vec<u16> = target.as_os_str().encode_wide().chain([0, 0]).collect();
        let mut op = SHFILEOPSTRUCTW {
            hwnd: std::ptr::null_mut(),
            wFunc: FO_DELETE,
            pFrom: from.as_ptr(),
            pTo: std::ptr::null(),
            fFlags: (FOF_ALLOWUNDO
                | FOF_NOCONFIRMATION
                | FOF_NOERRORUI
                | FOF_SILENT
                | FOF_WANTNUKEWARNING) as u16,
            fAnyOperationsAborted: 0,
            hNameMappings: std::ptr::null_mut(),
            lpszProgressTitle: std::ptr::null(),
        };
        let code = unsafe { SHFileOperationW(&mut op) };
        if op.fAnyOperationsAborted != 0 {
            return Err(unsupported("the Recycle Bin would not take the file"));
        }
        match code {
            0 => Ok(()),
            SHARING_VIOLATION | LOCK_VIOLATION => {
                Err(io::Error::other("another program is using the file"))
            }
            ACCESS_DENIED => Err(io::Error::new(
                io::ErrorKind::PermissionDenied,
                "Windows refused access to the file",
            )),
            other => Err(io::Error::other(format!(
                "the Recycle Bin refused the file (shell code {other:#x})"
            ))),
        }
    }
}

#[cfg(windows)]
mod winreg {
    use std::os::windows::ffi::OsStrExt;
    use std::path::PathBuf;

    use windows_sys::Win32::Foundation::ERROR_SUCCESS;
    use windows_sys::Win32::System::Registry::{
        HKEY, HKEY_CURRENT_USER, HKEY_LOCAL_MACHINE, REG_SZ, RRF_RT_REG_EXPAND_SZ, RRF_RT_REG_SZ,
        RegDeleteKeyValueW, RegGetValueW, RegSetKeyValueW,
    };

    const WEBVIEW2_CLIENT: &str = "{F3017226-FE2A-4295-8BDF-00C3A9A7E4C5}";
    const UNINSTALL_KEY: &str = "Software\\Microsoft\\Windows\\CurrentVersion\\Uninstall\\Forge";
    const MAX_VALUE_BYTES: u32 = 32 * 1024;

    fn wide(text: &str) -> Vec<u16> {
        std::ffi::OsStr::new(text)
            .encode_wide()
            .chain(std::iter::once(0))
            .collect()
    }

    pub(super) fn read_string(root: HKEY, subkey: &str, name: &str) -> Option<String> {
        read_value(root, subkey, name, RRF_RT_REG_SZ)
    }

    pub(super) fn read_expanded(root: HKEY, subkey: &str, name: &str) -> Option<String> {
        read_value(root, subkey, name, RRF_RT_REG_SZ | RRF_RT_REG_EXPAND_SZ)
    }

    fn read_value(root: HKEY, subkey: &str, name: &str, flags: u32) -> Option<String> {
        let subkey = wide(subkey);
        let name = wide(name);
        let mut bytes = 0u32;
        // SAFETY: both names are NUL-terminated and alive for the call; the data pointer is
        // null, so only the size is written to `bytes`.
        let status = unsafe {
            RegGetValueW(
                root,
                subkey.as_ptr(),
                name.as_ptr(),
                flags,
                std::ptr::null_mut(),
                std::ptr::null_mut(),
                &mut bytes,
            )
        };
        if status != ERROR_SUCCESS || bytes == 0 || bytes > MAX_VALUE_BYTES {
            return None;
        }
        let mut buf = vec![0u16; (bytes as usize).div_ceil(2)];
        let mut size = u32::try_from(buf.len() * 2).ok()?;
        // SAFETY: `buf` holds `size` writable bytes for the whole call; the names are as above.
        let status = unsafe {
            RegGetValueW(
                root,
                subkey.as_ptr(),
                name.as_ptr(),
                flags,
                std::ptr::null_mut(),
                buf.as_mut_ptr().cast(),
                &mut size,
            )
        };
        if status != ERROR_SUCCESS {
            return None;
        }
        let units = (size as usize / 2).min(buf.len());
        let text = String::from_utf16(buf.get(..units)?).ok()?;
        let text = text.trim_end_matches('\0').trim();
        (!text.is_empty()).then(|| text.to_owned())
    }

    pub(super) fn set_string(
        root: HKEY,
        subkey: &str,
        name: &str,
        value: &str,
    ) -> std::io::Result<()> {
        let subkey = wide(subkey);
        let name = wide(name);
        let data = wide(value);
        let bytes = u32::try_from(data.len() * 2)
            .map_err(|_| std::io::Error::from(std::io::ErrorKind::InvalidInput))?;
        // SAFETY: the names and `data` are NUL-terminated, alive for the call, and `bytes` is
        // the exact byte length of `data`.
        let status = unsafe {
            RegSetKeyValueW(
                root,
                subkey.as_ptr(),
                name.as_ptr(),
                REG_SZ,
                data.as_ptr().cast(),
                bytes,
            )
        };
        status_result(status)
    }

    pub(super) fn delete_value(root: HKEY, subkey: &str, name: &str) -> std::io::Result<()> {
        let subkey = wide(subkey);
        let name = wide(name);
        // SAFETY: both names are NUL-terminated and alive for the call.
        let status = unsafe { RegDeleteKeyValueW(root, subkey.as_ptr(), name.as_ptr()) };
        match status_result(status) {
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => Ok(()),
            other => other,
        }
    }

    fn status_result(status: u32) -> std::io::Result<()> {
        if status == ERROR_SUCCESS {
            Ok(())
        } else {
            Err(std::io::Error::from_raw_os_error(status as i32))
        }
    }

    pub(super) fn webview2_version() -> Option<String> {
        let clients = format!("Microsoft\\EdgeUpdate\\Clients\\{WEBVIEW2_CLIENT}");
        [
            (
                HKEY_LOCAL_MACHINE,
                format!("SOFTWARE\\WOW6432Node\\{clients}"),
            ),
            (HKEY_LOCAL_MACHINE, format!("SOFTWARE\\{clients}")),
            (HKEY_CURRENT_USER, format!("Software\\{clients}")),
        ]
        .into_iter()
        .filter_map(|(root, key)| read_string(root, &key, "pv"))
        .find(|version| version != "0.0.0.0")
    }

    pub(super) fn forge_install_location() -> Option<PathBuf> {
        let path = PathBuf::from(read_string(
            HKEY_CURRENT_USER,
            UNINSTALL_KEY,
            "InstallLocation",
        )?);
        path.is_absolute().then_some(path)
    }
}

#[cfg(windows)]
mod wintree {
    use std::ffi::{OsStr, OsString, c_void};
    use std::fs::File;
    use std::io;
    use std::mem::size_of;
    use std::os::windows::ffi::OsStrExt;
    use std::os::windows::io::FromRawHandle;
    use std::time::Duration;

    use windows_sys::Win32::Foundation::{
        CloseHandle, DUPLICATE_SAME_ACCESS, DuplicateHandle, GENERIC_READ, GENERIC_WRITE, HANDLE,
        INVALID_HANDLE_VALUE, WAIT_FAILED, WAIT_OBJECT_0, WAIT_TIMEOUT,
    };
    use windows_sys::Win32::Storage::FileSystem::{
        CreateFileW, FILE_SHARE_READ, FILE_SHARE_WRITE, OPEN_EXISTING,
    };
    use windows_sys::Win32::System::Console::{
        COORD, ClosePseudoConsole, CreatePseudoConsole, HPCON, PSEUDOCONSOLE_INHERIT_CURSOR,
        ResizePseudoConsole,
    };
    use windows_sys::Win32::System::JobObjects::{
        AssignProcessToJobObject, CreateJobObjectW, JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE,
        JOBOBJECT_BASIC_ACCOUNTING_INFORMATION, JOBOBJECT_EXTENDED_LIMIT_INFORMATION,
        JobObjectBasicAccountingInformation, JobObjectExtendedLimitInformation,
        QueryInformationJobObject, SetInformationJobObject, TerminateJobObject,
    };
    use windows_sys::Win32::System::Pipes::CreatePipe;
    use windows_sys::Win32::System::Threading::{
        CREATE_NO_WINDOW, CREATE_UNICODE_ENVIRONMENT, CreateProcessW,
        DeleteProcThreadAttributeList, EXTENDED_STARTUPINFO_PRESENT, GetCurrentProcess,
        GetExitCodeProcess, INFINITE, InitializeProcThreadAttributeList,
        LPPROC_THREAD_ATTRIBUTE_LIST, OpenProcess, PROC_THREAD_ATTRIBUTE_HANDLE_LIST,
        PROC_THREAD_ATTRIBUTE_JOB_LIST, PROC_THREAD_ATTRIBUTE_PSEUDOCONSOLE, PROCESS_INFORMATION,
        PROCESS_QUERY_LIMITED_INFORMATION, PROCESS_SET_QUOTA, PROCESS_TERMINATE,
        STARTF_USESTDHANDLES, STARTUPINFOEXW, UpdateProcThreadAttribute, WaitForSingleObject,
    };

    use super::{
        NO_CWD_SEARCH, ProcessExit, ProcessSpec, StdioMode, TerminalExit, TerminalPtySize,
        is_batch_file, resolve_for_child, system_root,
    };

    fn last_error() -> io::Error {
        io::Error::last_os_error()
    }

    struct OwnedHandle(HANDLE);

    // Windows kernel handles may be used and closed from another thread. Ownership stays
    // exclusive because OwnedHandle is neither Clone nor Sync.
    unsafe impl Send for OwnedHandle {}

    impl OwnedHandle {
        fn from_raw(raw: HANDLE) -> Self {
            OwnedHandle(raw)
        }

        fn raw(&self) -> HANDLE {
            self.0
        }

        fn into_raw(self) -> HANDLE {
            let raw = self.0;
            std::mem::forget(self);
            raw
        }
    }

    impl Drop for OwnedHandle {
        fn drop(&mut self) {
            if !self.0.is_null() && self.0 != INVALID_HANDLE_VALUE {
                // SAFETY: `self.0` is a live handle owned exclusively by this value, and this is
                // its single close.
                unsafe {
                    CloseHandle(self.0);
                }
            }
        }
    }

    pub struct ContainedChild {
        process: OwnedHandle,
        job: OwnedHandle,
        pid: u32,
        stdin: Option<File>,
        stdout: Option<File>,
        stderr: Option<File>,
        terminated: bool,
    }

    impl ContainedChild {
        pub fn pid(&self) -> u32 {
            self.pid
        }

        pub fn take_stdin(&mut self) -> Option<File> {
            self.stdin.take()
        }

        pub fn take_stdout(&mut self) -> Option<File> {
            self.stdout.take()
        }

        pub fn take_stderr(&mut self) -> Option<File> {
            self.stderr.take()
        }

        pub fn try_wait(&mut self) -> io::Result<Option<ProcessExit>> {
            match wait_for_process(self.process.raw(), 0)? {
                WAIT_OBJECT_0 => Ok(Some(exit_status(self.process.raw())?)),
                WAIT_TIMEOUT => Ok(None),
                other => Err(io::Error::other(format!(
                    "WaitForSingleObject returned {other}"
                ))),
            }
        }

        pub fn wait(&mut self) -> io::Result<ProcessExit> {
            match wait_for_process(self.process.raw(), INFINITE)? {
                WAIT_OBJECT_0 => exit_status(self.process.raw()),
                other => Err(io::Error::other(format!(
                    "WaitForSingleObject returned {other}"
                ))),
            }
        }

        pub fn terminate_tree(&mut self, grace: Duration) -> io::Result<()> {
            if self.terminated {
                return Ok(());
            }
            // SAFETY: `job` is a live job handle owned by this child object. Exit code 1 is only
            // the status Windows reports for processes that the job terminates.
            let ok = unsafe { TerminateJobObject(self.job.raw(), 1) };
            if ok == 0 {
                return Err(last_error());
            }
            self.terminated = true;
            let millis = grace.as_millis().min(u128::from(u32::MAX)) as u32;
            let _ = wait_for_process(self.process.raw(), millis)?;
            Ok(())
        }
    }

    impl Drop for ContainedChild {
        fn drop(&mut self) {
            // SAFETY: `job` is still owned by this value. Failure is safe to ignore because the
            // job handle closes right after this, and KILL_ON_JOB_CLOSE performs the same kill.
            unsafe {
                TerminateJobObject(self.job.raw(), 1);
            }
        }
    }

    fn wait_for_process(process: HANDLE, millis: u32) -> io::Result<u32> {
        // SAFETY: `process` is a live process handle owned by the caller; the call only waits.
        let result = unsafe { WaitForSingleObject(process, millis) };
        if result == WAIT_FAILED {
            return Err(last_error());
        }
        Ok(result)
    }

    fn exit_status(process: HANDLE) -> io::Result<ProcessExit> {
        let mut code = 0u32;
        // SAFETY: `process` is a live process handle and `code` is a valid out-pointer.
        let ok = unsafe { GetExitCodeProcess(process, &mut code) };
        if ok == 0 {
            return Err(last_error());
        }
        Ok(ProcessExit {
            code: Some(code as i32),
            signal: None,
        })
    }

    fn create_job() -> io::Result<OwnedHandle> {
        // SAFETY: null attributes and name are allowed; the returned handle is owned by us.
        let raw = unsafe { CreateJobObjectW(std::ptr::null(), std::ptr::null()) };
        if raw.is_null() {
            return Err(last_error());
        }
        let job = OwnedHandle::from_raw(raw);
        let mut info = JOBOBJECT_EXTENDED_LIMIT_INFORMATION::default();
        info.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE;
        // SAFETY: `job` is live, `info` is a valid extended-limit struct for the duration of the
        // call, and Windows copies it before returning.
        let ok = unsafe {
            SetInformationJobObject(
                job.raw(),
                JobObjectExtendedLimitInformation,
                (&info as *const JOBOBJECT_EXTENDED_LIMIT_INFORMATION).cast::<c_void>(),
                size_of::<JOBOBJECT_EXTENDED_LIMIT_INFORMATION>() as u32,
            )
        };
        if ok == 0 {
            return Err(last_error());
        }
        Ok(job)
    }

    struct AttributeList {
        buffer: Vec<u64>,
        ptr: LPPROC_THREAD_ATTRIBUTE_LIST,
    }

    impl AttributeList {
        fn new(count: u32) -> io::Result<Self> {
            let mut size = 0usize;
            // SAFETY: the null list pointer is the documented size probe; `size` is a valid
            // out-pointer. The call is expected to fail after writing the required size.
            unsafe {
                InitializeProcThreadAttributeList(std::ptr::null_mut(), count, 0, &mut size);
            }
            if size == 0 {
                return Err(last_error());
            }
            let words = size.div_ceil(size_of::<u64>());
            let mut buffer = vec![0u64; words];
            let ptr = buffer.as_mut_ptr().cast::<c_void>();
            // SAFETY: `buffer` is u64-aligned and at least `size` bytes long; `size` is a valid
            // in-out size pointer. The initialized list is deleted in Drop.
            let ok = unsafe { InitializeProcThreadAttributeList(ptr, count, 0, &mut size) };
            if ok == 0 {
                return Err(last_error());
            }
            Ok(AttributeList { buffer, ptr })
        }

        fn update(
            &mut self,
            attribute: u32,
            value: *const c_void,
            value_size: usize,
        ) -> io::Result<()> {
            // SAFETY: `ptr` is an initialized list owned by this value. `value` points to data
            // that outlives both this call and the later CreateProcessW call, as documented at
            // the call site. Windows copies neither attribute payload nor handles, so that
            // lifetime is the soundness requirement.
            let ok = unsafe {
                UpdateProcThreadAttribute(
                    self.ptr,
                    0,
                    attribute as usize,
                    value,
                    value_size,
                    std::ptr::null_mut(),
                    std::ptr::null(),
                )
            };
            if ok == 0 {
                return Err(last_error());
            }
            Ok(())
        }

        fn ptr(&self) -> LPPROC_THREAD_ATTRIBUTE_LIST {
            debug_assert!(!self.buffer.is_empty());
            self.ptr
        }
    }

    impl Drop for AttributeList {
        fn drop(&mut self) {
            // SAFETY: `ptr` is an initialized attribute list owned by this value, deleted once.
            unsafe {
                DeleteProcThreadAttributeList(self.ptr);
            }
        }
    }

    fn valid_handle(raw: HANDLE) -> bool {
        !raw.is_null() && raw != INVALID_HANDLE_VALUE
    }

    fn duplicate_inheritable(source: HANDLE) -> io::Result<OwnedHandle> {
        let mut target = std::ptr::null_mut();
        // SAFETY: `source` is a live handle owned by the caller. Both process parameters use the
        // current-process pseudo handle. `target` is a valid out-pointer; the duplicated handle
        // is owned by us. DUPLICATE_SAME_ACCESS keeps the source open.
        let ok = unsafe {
            DuplicateHandle(
                GetCurrentProcess(),
                source,
                GetCurrentProcess(),
                &mut target,
                0,
                1,
                DUPLICATE_SAME_ACCESS,
            )
        };
        if ok == 0 || !valid_handle(target) {
            return Err(last_error());
        }
        Ok(OwnedHandle::from_raw(target))
    }

    fn file_from_handle(handle: OwnedHandle) -> File {
        let raw = handle.into_raw();
        // SAFETY: `raw` is a live pipe or file handle whose ownership was just moved out of
        // OwnedHandle. File becomes the only owner and closes it once.
        unsafe { File::from_raw_handle(raw) }
    }

    fn anonymous_pipe() -> io::Result<(OwnedHandle, OwnedHandle)> {
        let mut read = std::ptr::null_mut();
        let mut write = std::ptr::null_mut();
        // SAFETY: null security attributes are allowed and create non-inheritable handles. The
        // out-pointers are valid. On success the two returned handles are owned by us.
        let ok = unsafe { CreatePipe(&mut read, &mut write, std::ptr::null(), 0) };
        if ok == 0 {
            return Err(last_error());
        }
        Ok((OwnedHandle::from_raw(read), OwnedHandle::from_raw(write)))
    }

    fn pipe_child_input() -> io::Result<(OwnedHandle, Option<File>)> {
        let (read, write) = anonymous_pipe()?;
        let child = duplicate_inheritable(read.raw())?;
        drop(read);
        Ok((child, Some(file_from_handle(write))))
    }

    fn pipe_child_output() -> io::Result<(OwnedHandle, Option<File>)> {
        let (read, write) = anonymous_pipe()?;
        let child = duplicate_inheritable(write.raw())?;
        drop(write);
        Ok((child, Some(file_from_handle(read))))
    }

    fn null_handle(read: bool) -> io::Result<OwnedHandle> {
        let name: Vec<u16> = "NUL\0".encode_utf16().collect();
        let access = if read { GENERIC_READ } else { GENERIC_WRITE };
        // SAFETY: `name` is a NUL-terminated UTF-16 string alive for the call. Null security
        // attributes and template handle are allowed. The returned handle is owned by us.
        let raw = unsafe {
            CreateFileW(
                name.as_ptr(),
                access,
                FILE_SHARE_READ | FILE_SHARE_WRITE,
                std::ptr::null(),
                OPEN_EXISTING,
                0,
                std::ptr::null_mut(),
            )
        };
        if !valid_handle(raw) {
            return Err(last_error());
        }
        let owned = OwnedHandle::from_raw(raw);
        duplicate_inheritable(owned.raw())
    }

    struct StdioHandles {
        child_stdin: OwnedHandle,
        child_stdout: OwnedHandle,
        child_stderr: OwnedHandle,
        parent_stdin: Option<File>,
        parent_stdout: Option<File>,
        parent_stderr: Option<File>,
    }

    fn stdio_pair(mode: StdioMode, input: bool) -> io::Result<(OwnedHandle, Option<File>)> {
        match (mode, input) {
            (StdioMode::Pipe, true) => pipe_child_input(),
            (StdioMode::Pipe, false) => pipe_child_output(),
            (StdioMode::Null, input) => null_handle(input).map(|handle| (handle, None)),
        }
    }

    fn prepare_stdio(spec: &ProcessSpec) -> io::Result<StdioHandles> {
        let (child_stdin, parent_stdin) = stdio_pair(spec.stdin, true)?;
        let (child_stdout, parent_stdout) = stdio_pair(spec.stdout, false)?;
        let (child_stderr, parent_stderr) = stdio_pair(spec.stderr, false)?;
        Ok(StdioHandles {
            child_stdin,
            child_stdout,
            child_stderr,
            parent_stdin,
            parent_stdout,
            parent_stderr,
        })
    }

    fn folded_key(key: &OsStr) -> Vec<u16> {
        let mut folded = Vec::new();
        for unit in char::decode_utf16(key.encode_wide()) {
            match unit {
                Ok(ch) => {
                    for upper in ch.to_uppercase() {
                        let mut encoded = [0u16; 2];
                        folded.extend_from_slice(upper.encode_utf16(&mut encoded));
                    }
                }
                Err(err) => folded.push(err.unpaired_surrogate()),
            }
        }
        folded
    }

    fn validate_env(spec: &ProcessSpec) -> io::Result<()> {
        for key in spec
            .env_removals
            .iter()
            .chain(spec.env_overrides.iter().map(|(key, _)| key))
        {
            if key.is_empty()
                || key
                    .encode_wide()
                    .any(|unit| unit == 0 || unit == u16::from(b'='))
            {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidInput,
                    "environment names must not be empty or contain NUL or '='",
                ));
            }
        }
        for (_, value) in &spec.env_overrides {
            if value.encode_wide().any(|unit| unit == 0) {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidInput,
                    "environment values must not contain NUL",
                ));
            }
        }
        Ok(())
    }

    fn environment_block(spec: &ProcessSpec) -> io::Result<Vec<u16>> {
        validate_env(spec)?;
        let mut entries: Vec<(OsString, OsString)> = Vec::new();
        for (key, value) in std::env::vars_os() {
            let folded = folded_key(&key);
            if entries
                .iter()
                .any(|(existing, _)| folded_key(existing) == folded)
                || spec
                    .env_removals
                    .iter()
                    .any(|removed| folded_key(removed) == folded)
            {
                continue;
            }
            entries.push((key, value));
        }
        for (key, value) in &spec.env_overrides {
            let folded = folded_key(key);
            entries.retain(|(existing, _)| folded_key(existing) != folded);
            entries.push((key.clone(), value.clone()));
        }
        entries.retain(|(key, _)| {
            let folded = folded_key(key);
            folded != folded_key(OsStr::new("PWD")) && folded != folded_key(OsStr::new("OLDPWD"))
        });
        entries.sort_by_key(|(key, _)| folded_key(key));

        let mut block = Vec::new();
        for (key, value) in entries {
            block.extend(key.encode_wide());
            block.push(u16::from(b'='));
            block.extend(value.encode_wide());
            block.push(0);
        }
        block.push(0);
        Ok(block)
    }

    fn append_msvc_arg(out: &mut Vec<u16>, arg: &OsStr) -> io::Result<()> {
        let wide: Vec<u16> = arg.encode_wide().collect();
        if wide.contains(&0) {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "argv values must not contain NUL",
            ));
        }
        let quote = wide.is_empty()
            || wide.iter().any(|unit| {
                *unit == u16::from(b' ') || *unit == u16::from(b'\t') || *unit == u16::from(b'"')
            });
        if !quote {
            out.extend(wide);
            return Ok(());
        }

        out.push(u16::from(b'"'));
        let mut backslashes = 0usize;
        for unit in wide {
            if unit == u16::from(b'\\') {
                backslashes += 1;
                continue;
            }
            if unit == u16::from(b'"') {
                for _ in 0..(backslashes * 2 + 1) {
                    out.push(u16::from(b'\\'));
                }
                out.push(u16::from(b'"'));
            } else {
                for _ in 0..backslashes {
                    out.push(u16::from(b'\\'));
                }
                out.push(unit);
            }
            backslashes = 0;
        }
        for _ in 0..(backslashes * 2) {
            out.push(u16::from(b'\\'));
        }
        out.push(u16::from(b'"'));
        Ok(())
    }

    fn command_line(spec: &ProcessSpec) -> io::Result<Vec<u16>> {
        if spec.program.is_empty() {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "program must not be empty",
            ));
        }
        let mut line = Vec::new();
        append_msvc_arg(&mut line, &spec.program)?;
        for arg in &spec.args {
            line.push(u16::from(b' '));
            append_msvc_arg(&mut line, arg)?;
        }
        line.push(0);
        Ok(line)
    }

    fn wide_path(path: &std::path::Path) -> io::Result<Vec<u16>> {
        let mut wide: Vec<u16> = path.as_os_str().encode_wide().collect();
        if wide.contains(&0) {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "paths must not contain NUL",
            ));
        }
        wide.push(0);
        Ok(wide)
    }

    struct Launch {
        application: Option<Vec<u16>>,
        line: Vec<u16>,
        environment: Vec<u16>,
    }

    impl Launch {
        fn application(&self) -> *const u16 {
            self.application
                .as_ref()
                .map_or(std::ptr::null(), |path| path.as_ptr())
        }
    }

    fn append_batch_word(out: &mut Vec<u16>, word: &OsStr) -> io::Result<()> {
        const QUOTE: u16 = b'"' as u16;
        const BACKSLASH: u16 = b'\\' as u16;
        const PERCENT: u16 = b'%' as u16;
        let wide: Vec<u16> = word.encode_wide().collect();
        if wide.iter().any(|unit| matches!(*unit, 0 | 0x0A | 0x0D)) {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "a batch file cannot take a line break or NUL in an argument; pass the text in a file",
            ));
        }
        out.push(QUOTE);
        let mut backslashes = 0usize;
        for unit in wide {
            if unit == BACKSLASH {
                backslashes += 1;
            } else {
                if unit == QUOTE {
                    out.extend(std::iter::repeat_n(BACKSLASH, backslashes));
                    out.push(QUOTE);
                } else if unit == PERCENT {
                    out.extend("%%cd:~,".encode_utf16());
                }
                backslashes = 0;
            }
            out.push(unit);
        }
        out.extend(std::iter::repeat_n(BACKSLASH, backslashes));
        out.push(QUOTE);
        Ok(())
    }

    fn batch_line(script: &std::path::Path, args: &[OsString]) -> io::Result<Vec<u16>> {
        let text = script.as_os_str().to_string_lossy();
        let script = match text.strip_prefix(r"\\?\") {
            Some(plain) if plain.as_bytes().get(1) == Some(&b':') => OsStr::new(plain),
            _ => script.as_os_str(),
        };
        let mut line: Vec<u16> = "cmd.exe /d /e:ON /v:OFF /c \"".encode_utf16().collect();
        append_batch_word(&mut line, script)?;
        for arg in args {
            line.push(u16::from(b' '));
            append_batch_word(&mut line, arg)?;
        }
        line.extend([u16::from(b'"'), 0]);
        Ok(line)
    }

    fn launch(spec: &ProcessSpec) -> io::Result<Launch> {
        let Some(found) = resolve_for_child(spec)? else {
            return Ok(Launch {
                application: None,
                line: command_line(spec)?,
                environment: environment_block(spec)?,
            });
        };
        if !is_batch_file(&found) {
            return Ok(Launch {
                application: Some(wide_path(&found)?),
                line: command_line(spec)?,
                environment: environment_block(spec)?,
            });
        }
        let mut guarded = spec.clone();
        guarded
            .env_overrides
            .push((NO_CWD_SEARCH.into(), "1".into()));
        Ok(Launch {
            application: Some(wide_path(&system_root().join("System32").join("cmd.exe"))?),
            line: batch_line(&found, &spec.args)?,
            environment: environment_block(&guarded)?,
        })
    }

    pub fn spawn(spec: &ProcessSpec) -> io::Result<ContainedChild> {
        let job = create_job()?;
        let stdio = prepare_stdio(spec)?;
        let mut attributes = AttributeList::new(2)?;
        let jobs = [job.raw()];
        attributes.update(
            PROC_THREAD_ATTRIBUTE_JOB_LIST,
            jobs.as_ptr().cast::<c_void>(),
            size_of::<[HANDLE; 1]>(),
        )?;
        let inherited = [
            stdio.child_stdin.raw(),
            stdio.child_stdout.raw(),
            stdio.child_stderr.raw(),
        ];
        attributes.update(
            PROC_THREAD_ATTRIBUTE_HANDLE_LIST,
            inherited.as_ptr().cast::<c_void>(),
            size_of::<[HANDLE; 3]>(),
        )?;

        let mut launch = launch(spec)?;
        let cwd = wide_path(&spec.cwd)?;
        let mut startup = STARTUPINFOEXW::default();
        startup.StartupInfo.cb = size_of::<STARTUPINFOEXW>() as u32;
        startup.StartupInfo.dwFlags = STARTF_USESTDHANDLES;
        startup.StartupInfo.hStdInput = stdio.child_stdin.raw();
        startup.StartupInfo.hStdOutput = stdio.child_stdout.raw();
        startup.StartupInfo.hStdError = stdio.child_stderr.raw();
        startup.lpAttributeList = attributes.ptr();
        let mut process_info = PROCESS_INFORMATION::default();
        let flags = CREATE_NO_WINDOW | CREATE_UNICODE_ENVIRONMENT | EXTENDED_STARTUPINFO_PRESENT;

        // SAFETY: every pointer is valid for the call. The application name is null or a
        // NUL-terminated path owned by `launch`. `line` is a mutable NUL-terminated
        // UTF-16 command line because CreateProcessW may write into it. `environment` is a
        // double-NUL-terminated UTF-16 block because CREATE_UNICODE_ENVIRONMENT is set. `cwd` is
        // NUL-terminated. `startup` points at an initialized attribute list whose backing buffer
        // and whose job/handle arrays `jobs` and `inherited` all outlive this call. The three
        // standard handles are live inheritable handles. Null security attributes are allowed.
        // On success Windows duplicates the standard handles into the child, so the parent-side
        // child ends are closed below exactly once.
        let created = unsafe {
            CreateProcessW(
                launch.application(),
                launch.line.as_mut_ptr(),
                std::ptr::null(),
                std::ptr::null(),
                1,
                flags,
                launch.environment.as_ptr().cast::<c_void>(),
                cwd.as_ptr(),
                (&mut startup as *mut STARTUPINFOEXW).cast(),
                &mut process_info,
            )
        };
        if created == 0 {
            return Err(last_error());
        }

        let process = OwnedHandle::from_raw(process_info.hProcess);
        let thread = OwnedHandle::from_raw(process_info.hThread);
        drop(thread);
        let pid = process_info.dwProcessId;
        let StdioHandles {
            child_stdin,
            child_stdout,
            child_stderr,
            parent_stdin,
            parent_stdout,
            parent_stderr,
        } = stdio;
        drop(child_stdin);
        drop(child_stdout);
        drop(child_stderr);

        Ok(ContainedChild {
            process,
            job,
            pid,
            stdin: parent_stdin,
            stdout: parent_stdout,
            stderr: parent_stderr,
            terminated: false,
        })
    }

    const PSEUDOCONSOLE_RESIZE_QUIRK: u32 = 0x2;
    const PSEUDOCONSOLE_WIN32_INPUT_MODE: u32 = 0x4;

    struct PseudoCon(HPCON);

    // HPCON is an opaque kernel-owned pseudoconsole handle. Resize and close are process-wide
    // handle operations; ownership stays unique because PseudoCon is not Clone.
    unsafe impl Send for PseudoCon {}
    unsafe impl Sync for PseudoCon {}

    impl PseudoCon {
        fn raw(&self) -> HPCON {
            self.0
        }
    }

    impl Drop for PseudoCon {
        fn drop(&mut self) {
            if self.0 != 0 {
                // SAFETY: `self.0` is a live pseudoconsole handle owned exclusively by this value,
                // and this is its single close.
                unsafe {
                    ClosePseudoConsole(self.0);
                }
            }
        }
    }

    fn hresult_error(operation: &str, result: i32) -> io::Error {
        io::Error::other(format!("{operation} failed: HRESULT {result:#x}"))
    }

    fn create_pseudo_console(
        size: TerminalPtySize,
        input: HANDLE,
        output: HANDLE,
    ) -> io::Result<PseudoCon> {
        let mut con = 0;
        // SAFETY: `input` and `output` are live pipe handles for the call, `con` is a valid
        // out-pointer, and Windows owns any pseudoconsole references it duplicates before return.
        let result = unsafe {
            CreatePseudoConsole(
                COORD {
                    X: size.cols as i16,
                    Y: size.rows as i16,
                },
                input,
                output,
                PSEUDOCONSOLE_INHERIT_CURSOR
                    | PSEUDOCONSOLE_RESIZE_QUIRK
                    | PSEUDOCONSOLE_WIN32_INPUT_MODE,
                &mut con,
            )
        };
        if result != 0 {
            return Err(hresult_error("CreatePseudoConsole", result));
        }
        Ok(PseudoCon(con))
    }

    pub struct TerminalMaster {
        con: PseudoCon,
        readable: File,
        writable: Option<File>,
    }

    impl TerminalMaster {
        pub fn try_clone_reader(&self) -> io::Result<Box<dyn io::Read + Send>> {
            Ok(Box::new(self.readable.try_clone()?))
        }

        pub fn take_writer(&mut self) -> io::Result<Box<dyn io::Write + Send>> {
            let writer = self.writable.take().ok_or_else(|| {
                io::Error::new(io::ErrorKind::BrokenPipe, "terminal writer already taken")
            })?;
            Ok(Box::new(writer))
        }

        pub fn resize(&self, size: TerminalPtySize) -> io::Result<()> {
            // SAFETY: `con` is a live pseudoconsole handle owned by this master; COORD is passed
            // by value and no memory is kept by Windows.
            let result = unsafe {
                ResizePseudoConsole(
                    self.con.raw(),
                    COORD {
                        X: size.cols as i16,
                        Y: size.rows as i16,
                    },
                )
            };
            if result != 0 {
                return Err(hresult_error("ResizePseudoConsole", result));
            }
            Ok(())
        }
    }

    pub struct TerminalChild {
        process: OwnedHandle,
        pid: u32,
    }

    impl TerminalChild {
        pub fn process_id(&self) -> u32 {
            self.pid
        }

        pub fn try_wait(&mut self) -> io::Result<Option<TerminalExit>> {
            match wait_for_process(self.process.raw(), 0)? {
                WAIT_OBJECT_0 => {
                    let mut code = 0u32;
                    // SAFETY: `process` is a live process handle and `code` is a valid
                    // out-pointer for the call.
                    let ok = unsafe { GetExitCodeProcess(self.process.raw(), &mut code) };
                    if ok == 0 {
                        return Err(last_error());
                    }
                    Ok(Some(TerminalExit { code, signal: None }))
                }
                WAIT_TIMEOUT => Ok(None),
                other => Err(io::Error::other(format!(
                    "WaitForSingleObject returned {other}"
                ))),
            }
        }
    }

    /// Spawn a terminal shell with the pseudoconsole and kill-on-close job in the same process
    /// attribute list. There is no post-spawn adoption window for a fast child to escape.
    pub fn spawn_terminal(
        spec: &ProcessSpec,
        size: TerminalPtySize,
    ) -> io::Result<(TerminalMaster, TerminalChild, TreeGuard)> {
        let job = create_job()?;
        let (console_input, parent_input) = anonymous_pipe()?;
        let (parent_output, console_output) = anonymous_pipe()?;
        let con = create_pseudo_console(size, console_input.raw(), console_output.raw())?;
        drop(console_input);
        drop(console_output);

        let mut attributes = AttributeList::new(2)?;
        attributes.update(
            PROC_THREAD_ATTRIBUTE_PSEUDOCONSOLE,
            con.raw() as usize as *const c_void,
            size_of::<HPCON>(),
        )?;
        let jobs = [job.raw()];
        attributes.update(
            PROC_THREAD_ATTRIBUTE_JOB_LIST,
            jobs.as_ptr().cast::<c_void>(),
            size_of::<[HANDLE; 1]>(),
        )?;

        let mut launch = launch(spec)?;
        let cwd = wide_path(&spec.cwd)?;
        let mut startup = STARTUPINFOEXW::default();
        startup.StartupInfo.cb = size_of::<STARTUPINFOEXW>() as u32;
        startup.StartupInfo.dwFlags = STARTF_USESTDHANDLES;
        startup.StartupInfo.hStdInput = INVALID_HANDLE_VALUE;
        startup.StartupInfo.hStdOutput = INVALID_HANDLE_VALUE;
        startup.StartupInfo.hStdError = INVALID_HANDLE_VALUE;
        startup.lpAttributeList = attributes.ptr();
        let mut process_info = PROCESS_INFORMATION::default();
        let flags = CREATE_UNICODE_ENVIRONMENT | EXTENDED_STARTUPINFO_PRESENT;

        // SAFETY: every pointer is valid for the call. `line` is a mutable NUL-terminated UTF-16
        // command line because CreateProcessW may write into it. `environment` is a
        // double-NUL-terminated UTF-16 block because CREATE_UNICODE_ENVIRONMENT is set. `cwd` is
        // NUL-terminated. `startup` points at an initialized attribute list whose backing buffer
        // and whose job array outlive this call. The pseudoconsole attribute carries the live
        // HPCON value documented for PROC_THREAD_ATTRIBUTE_PSEUDOCONSOLE. Handle inheritance is
        // off because a pseudoconsole child receives console handles rather than inherited pipes.
        let created = unsafe {
            CreateProcessW(
                launch.application(),
                launch.line.as_mut_ptr(),
                std::ptr::null(),
                std::ptr::null(),
                0,
                flags,
                launch.environment.as_ptr().cast::<c_void>(),
                cwd.as_ptr(),
                (&mut startup as *mut STARTUPINFOEXW).cast(),
                &mut process_info,
            )
        };
        if created == 0 {
            return Err(last_error());
        }

        let process = OwnedHandle::from_raw(process_info.hProcess);
        let thread = OwnedHandle::from_raw(process_info.hThread);
        drop(thread);
        let pid = process_info.dwProcessId;
        let master = TerminalMaster {
            con,
            readable: file_from_handle(parent_output),
            writable: Some(file_from_handle(parent_input)),
        };
        Ok((
            master,
            TerminalChild { process, pid },
            TreeGuard {
                job,
                terminated: false,
            },
        ))
    }

    /// A kill-on-close job owning an already-started process and its later descendants.
    pub struct TreeGuard {
        job: OwnedHandle,
        terminated: bool,
    }

    impl TreeGuard {
        pub fn active_processes(&self) -> u32 {
            let mut info = JOBOBJECT_BASIC_ACCOUNTING_INFORMATION::default();
            // SAFETY: `job` is live and `info` is a valid accounting-struct out-buffer for the
            // duration of the call. Windows writes no memory after returning.
            let ok = unsafe {
                QueryInformationJobObject(
                    self.job.raw(),
                    JobObjectBasicAccountingInformation,
                    (&mut info as *mut JOBOBJECT_BASIC_ACCOUNTING_INFORMATION).cast::<c_void>(),
                    size_of::<JOBOBJECT_BASIC_ACCOUNTING_INFORMATION>() as u32,
                    std::ptr::null_mut(),
                )
            };
            if ok == 0 { 0 } else { info.ActiveProcesses }
        }

        /// Kill every process in the job. Repeating the call is a no-op.
        pub fn terminate_tree(&mut self) -> io::Result<()> {
            if self.terminated {
                return Ok(());
            }
            // SAFETY: `job` is a live job handle owned by this guard.
            let ok = unsafe { TerminateJobObject(self.job.raw(), 1) };
            if ok == 0 {
                return Err(last_error());
            }
            self.terminated = true;
            Ok(())
        }
    }

    impl Drop for TreeGuard {
        fn drop(&mut self) {
            // SAFETY: `job` is still owned by this guard. Closing it right after this call also
            // kills the tree through KILL_ON_JOB_CLOSE if termination failed.
            unsafe {
                TerminateJobObject(self.job.raw(), 1);
            }
        }
    }

    /// Adopt an existing process into a new kill-on-close job. The caller must adopt before the
    /// process can spawn interesting grandchildren; terminal shells are adopted at their prompt.
    pub fn adopt(pid: u32) -> io::Result<TreeGuard> {
        let job = create_job()?;
        let access = PROCESS_SET_QUOTA | PROCESS_TERMINATE | PROCESS_QUERY_LIMITED_INFORMATION;
        // SAFETY: scalar arguments only; the returned handle, when non-null, is owned by us.
        let process = unsafe { OpenProcess(access, 0, pid) };
        if process.is_null() {
            return Err(last_error());
        }
        let process = OwnedHandle::from_raw(process);
        // SAFETY: both handles are live for the call; Windows stores the process in the job
        // rather than borrowing either handle.
        let ok = unsafe { AssignProcessToJobObject(job.raw(), process.raw()) };
        if ok == 0 {
            return Err(last_error());
        }
        Ok(TreeGuard {
            job,
            terminated: false,
        })
    }
}

#[cfg(unix)]
mod unixtree {
    use std::ffi::OsStr;
    use std::fs::File;
    use std::io;
    #[cfg(target_os = "macos")]
    use std::mem::size_of;
    use std::os::fd::OwnedFd;
    use std::os::unix::ffi::OsStrExt;
    use std::os::unix::process::{CommandExt, ExitStatusExt};
    use std::process::{Child, Command, Stdio};
    use std::thread::sleep;
    use std::time::{Duration, Instant};

    use portable_pty::native_pty_system;

    use super::{
        ProcessExit, ProcessSpec, StdioMode, TerminalExit, TerminalPtySize, resolve_for_child,
    };

    pub struct ContainedChild {
        child: Child,
        pgid: i32,
        stdin: Option<File>,
        stdout: Option<File>,
        stderr: Option<File>,
        terminated: bool,
    }

    impl ContainedChild {
        pub fn pid(&self) -> u32 {
            self.child.id()
        }

        pub fn take_stdin(&mut self) -> Option<File> {
            self.stdin.take()
        }

        pub fn take_stdout(&mut self) -> Option<File> {
            self.stdout.take()
        }

        pub fn take_stderr(&mut self) -> Option<File> {
            self.stderr.take()
        }

        pub fn try_wait(&mut self) -> io::Result<Option<ProcessExit>> {
            self.child.try_wait().map(|status| status.map(exit_status))
        }

        pub fn wait(&mut self) -> io::Result<ProcessExit> {
            self.child.wait().map(exit_status)
        }

        pub fn terminate_tree(&mut self, grace: Duration) -> io::Result<()> {
            if self.terminated {
                return Ok(());
            }
            signal_group(self.pgid, libc::SIGTERM)?;
            let start = Instant::now();
            while start.elapsed() < grace && group_exists(self.pgid) {
                let _ = self.child.try_wait();
                sleep(Duration::from_millis(10));
            }
            if group_exists(self.pgid) {
                signal_group(self.pgid, libc::SIGKILL)?;
            }
            let _ = self.child.try_wait();
            self.terminated = true;
            Ok(())
        }
    }

    impl Drop for ContainedChild {
        fn drop(&mut self) {
            if !self.terminated {
                let _ = signal_group(self.pgid, libc::SIGKILL);
            }
            let _ = self.child.kill();
            let _ = self.child.wait();
        }
    }

    fn exit_status(status: std::process::ExitStatus) -> ProcessExit {
        ProcessExit {
            code: status.code(),
            signal: status.signal(),
        }
    }

    fn validate_os(value: &OsStr, name: &str) -> io::Result<()> {
        if value.as_bytes().contains(&0) {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                format!("{name} must not contain NUL"),
            ));
        }
        Ok(())
    }

    fn validate_spec(spec: &ProcessSpec) -> io::Result<()> {
        if spec.program.is_empty() {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "program must not be empty",
            ));
        }
        validate_os(&spec.program, "program")?;
        validate_os(spec.cwd.as_os_str(), "cwd")?;
        for arg in &spec.args {
            validate_os(arg, "argv values")?;
        }
        for key in spec
            .env_removals
            .iter()
            .chain(spec.env_overrides.iter().map(|(key, _)| key))
        {
            if key.is_empty() || key.as_bytes().contains(&b'=') {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidInput,
                    "environment names must not be empty or contain '='",
                ));
            }
            validate_os(key, "environment names")?;
        }
        for (_, value) in &spec.env_overrides {
            validate_os(value, "environment values")?;
        }
        Ok(())
    }

    fn stdio(mode: StdioMode) -> Stdio {
        match mode {
            StdioMode::Null => Stdio::null(),
            StdioMode::Pipe => Stdio::piped(),
        }
    }

    fn signal_group(pgid: i32, signal: i32) -> io::Result<()> {
        // SAFETY: `kill` is one process-control call with scalar inputs and no memory access. A
        // negative pid addresses the process group that `process_group(0)` created.
        let result = unsafe { libc::kill(-pgid, signal) };
        if result == 0 {
            return Ok(());
        }
        let err = io::Error::last_os_error();
        if err.raw_os_error() == Some(libc::ESRCH) {
            Ok(())
        } else {
            Err(err)
        }
    }

    fn group_exists(pgid: i32) -> bool {
        // SAFETY: signal 0 performs the liveness check only; a negative pid addresses the
        // process group. No memory is passed or kept.
        let result = unsafe { libc::kill(-pgid, 0) };
        if result == 0 {
            return true;
        }
        io::Error::last_os_error().raw_os_error() != Some(libc::ESRCH)
    }

    pub fn spawn(spec: &ProcessSpec) -> io::Result<ContainedChild> {
        validate_spec(spec)?;
        let found = resolve_for_child(spec)?;
        let mut cmd = match &found {
            Some(path) => Command::new(path),
            None => Command::new(&spec.program),
        };
        if found.is_some() {
            cmd.arg0(&spec.program);
        }
        cmd.args(&spec.args)
            .current_dir(&spec.cwd)
            .stdin(stdio(spec.stdin))
            .stdout(stdio(spec.stdout))
            .stderr(stdio(spec.stderr))
            .process_group(0);
        for key in &spec.env_removals {
            cmd.env_remove(key);
        }
        for (key, value) in &spec.env_overrides {
            cmd.env(key, value);
        }
        cmd.env("PWD", &spec.cwd).env_remove("OLDPWD");
        let mut child = cmd.spawn()?;
        let pgid = child.id() as i32;
        let stdin = child
            .stdin
            .take()
            .map(|pipe| File::from(OwnedFd::from(pipe)));
        let stdout = child
            .stdout
            .take()
            .map(|pipe| File::from(OwnedFd::from(pipe)));
        let stderr = child
            .stderr
            .take()
            .map(|pipe| File::from(OwnedFd::from(pipe)));
        Ok(ContainedChild {
            child,
            pgid,
            stdin,
            stdout,
            stderr,
            terminated: false,
        })
    }

    pub struct TerminalMaster {
        inner: Box<dyn portable_pty::MasterPty + Send>,
    }

    impl TerminalMaster {
        pub fn try_clone_reader(&self) -> io::Result<Box<dyn io::Read + Send>> {
            self.inner
                .try_clone_reader()
                .map_err(|err| io::Error::other(err.to_string()))
        }

        pub fn take_writer(&mut self) -> io::Result<Box<dyn io::Write + Send>> {
            self.inner
                .take_writer()
                .map_err(|err| io::Error::other(err.to_string()))
        }

        pub fn resize(&self, size: TerminalPtySize) -> io::Result<()> {
            self.inner
                .resize(portable_pty::PtySize {
                    rows: size.rows,
                    cols: size.cols,
                    pixel_width: 0,
                    pixel_height: 0,
                })
                .map_err(|err| io::Error::other(err.to_string()))
        }
    }

    pub struct TerminalChild {
        inner: Box<dyn portable_pty::Child + Send + Sync>,
        pid: u32,
    }

    impl TerminalChild {
        pub fn process_id(&self) -> u32 {
            self.pid
        }

        pub fn try_wait(&mut self) -> io::Result<Option<TerminalExit>> {
            self.inner.try_wait().map(|status| {
                status.map(|status| TerminalExit {
                    code: status.exit_code(),
                    signal: status.signal().map(str::to_owned),
                })
            })
        }
    }

    /// Spawn a Unix terminal shell. `portable-pty` makes it a session and process-group leader
    /// as part of creation, so descendants are in the guard's group from their first instruction.
    pub fn spawn_terminal(
        spec: &ProcessSpec,
        size: TerminalPtySize,
    ) -> io::Result<(TerminalMaster, TerminalChild, TreeGuard)> {
        validate_spec(spec)?;
        let found = resolve_for_child(spec)?;
        let pair = native_pty_system()
            .openpty(portable_pty::PtySize {
                rows: size.rows,
                cols: size.cols,
                pixel_width: 0,
                pixel_height: 0,
            })
            .map_err(|err| io::Error::other(err.to_string()))?;
        let program = found
            .as_ref()
            .map_or(spec.program.as_os_str(), |path| path.as_os_str());
        let mut command = portable_pty::CommandBuilder::new(program);
        for arg in &spec.args {
            command.arg(arg);
        }
        command.cwd(&spec.cwd);
        for key in &spec.env_removals {
            command.env_remove(key);
        }
        for (key, value) in &spec.env_overrides {
            command.env(key, value);
        }
        command.env("PWD", &spec.cwd);
        command.env_remove("OLDPWD");
        let child = pair
            .slave
            .spawn_command(command)
            .map_err(|err| io::Error::other(err.to_string()))?;
        drop(pair.slave);
        let pid = child
            .process_id()
            .ok_or_else(|| io::Error::other("PTY child has no process id"))?;
        let tree = adopt(pid)?;
        Ok((
            TerminalMaster { inner: pair.master },
            TerminalChild { inner: child, pid },
            tree,
        ))
    }

    pub struct TreeGuard {
        pid: i32,
        terminated: bool,
    }

    impl TreeGuard {
        /// The shell plus its direct children. The foreground command is a direct child.
        pub fn active_processes(&self) -> u32 {
            if !process_exists(self.pid) {
                return 0;
            }
            1 + direct_child_count(self.pid) as u32
        }

        /// SIGTERM the group, wait up to `grace`, then SIGKILL it. Repeating is a no-op.
        pub fn terminate_tree(&mut self, grace: Duration) -> io::Result<()> {
            if self.terminated {
                return Ok(());
            }
            signal_group(self.pid, libc::SIGTERM)?;
            let start = Instant::now();
            while start.elapsed() < grace && group_exists(self.pid) {
                sleep(Duration::from_millis(10));
            }
            if group_exists(self.pid) {
                signal_group(self.pid, libc::SIGKILL)?;
            }
            self.terminated = true;
            Ok(())
        }
    }

    impl Drop for TreeGuard {
        fn drop(&mut self) {
            if !self.terminated {
                let _ = signal_group(self.pid, libc::SIGKILL);
            }
        }
    }

    /// Adopt an existing PTY shell. `portable-pty` makes the shell a session and process-group
    /// leader, so its process id is also its group id on Unix.
    pub fn adopt(pid: u32) -> io::Result<TreeGuard> {
        if pid == 0 || pid > i32::MAX as u32 {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "pid is out of range",
            ));
        }
        Ok(TreeGuard {
            pid: pid as i32,
            terminated: false,
        })
    }

    fn process_exists(pid: i32) -> bool {
        // SAFETY: signal 0 performs only the process-existence check; pid is scalar input and no
        // memory is passed or kept.
        let result = unsafe { libc::kill(pid, 0) };
        if result == 0 {
            return true;
        }
        io::Error::last_os_error().raw_os_error() != Some(libc::ESRCH)
    }

    #[cfg(target_os = "macos")]
    fn direct_child_count(pid: i32) -> usize {
        let mut pids = vec![0 as libc::pid_t; 4096];
        // SAFETY: `pids` is a valid mutable buffer of the exact byte length passed. The call
        // writes only pid values into it and returns bytes written.
        let written = unsafe {
            libc::proc_listchildpids(
                pid,
                pids.as_mut_ptr().cast::<std::ffi::c_void>(),
                (pids.len() * size_of::<libc::pid_t>()) as i32,
            )
        };
        if written <= 0 {
            return 0;
        }
        let count = (written as usize) / size_of::<libc::pid_t>();
        pids.iter().take(count).filter(|pid| **pid != 0).count()
    }

    #[cfg(target_os = "linux")]
    fn direct_child_count(pid: i32) -> usize {
        let mut count = 0;
        let Ok(entries) = std::fs::read_dir("/proc") else {
            return 0;
        };
        for entry in entries.flatten() {
            let name = entry.file_name();
            let Ok(bytes) = std::fs::read(entry.path().join("stat")) else {
                continue;
            };
            let Ok(text) = String::from_utf8(bytes) else {
                continue;
            };
            let Some(end_comm) = text.rfind(')') else {
                continue;
            };
            let parent = text[end_comm..]
                .split_whitespace()
                .nth(2)
                .and_then(|value| value.parse::<i32>().ok());
            if parent == Some(pid) && name.to_string_lossy().parse::<i32>().is_ok() {
                count += 1;
            }
        }
        count
    }

    #[cfg(all(unix, not(any(target_os = "macos", target_os = "linux"))))]
    fn direct_child_count(_pid: i32) -> usize {
        0
    }
}

#[cfg(windows)]
pub use winsec::{
    check_pipe_server_owner, create_owner_only_pipe, current_user_sid, dacl_sids,
    pipe_server_process_id,
};

/// Win32 security helpers: owner-only pipes and folders, and "who owns the pipe server".
#[cfg(windows)]
mod winsec {
    use std::ffi::c_void;
    use std::io;
    use std::os::windows::ffi::OsStrExt;
    use std::os::windows::io::RawHandle;
    use std::path::Path;

    use tokio::net::windows::named_pipe::{NamedPipeServer, ServerOptions};
    use windows_sys::Win32::Foundation::{
        CloseHandle, ERROR_ACCESS_DENIED, GetLastError, HANDLE, LocalFree, WAIT_TIMEOUT,
    };
    use windows_sys::Win32::Security::Authorization::{
        ConvertSidToStringSidW, ConvertStringSecurityDescriptorToSecurityDescriptorW,
        GetNamedSecurityInfoW, SDDL_REVISION_1, SE_FILE_OBJECT, SetNamedSecurityInfoW,
    };
    use windows_sys::Win32::Security::{
        ACCESS_ALLOWED_ACE, ACE_HEADER, ACL, ACL_SIZE_INFORMATION, AclSizeInformation,
        DACL_SECURITY_INFORMATION, GetAce, GetAclInformation, GetSecurityDescriptorDacl,
        GetTokenInformation, PROTECTED_DACL_SECURITY_INFORMATION, PSECURITY_DESCRIPTOR, PSID,
        SECURITY_ATTRIBUTES, TOKEN_QUERY, TOKEN_USER, TokenUser,
    };
    use windows_sys::Win32::System::Pipes::GetNamedPipeServerProcessId;
    use windows_sys::Win32::System::Threading::{
        GetCurrentProcess, OpenProcess, OpenProcessToken, PROCESS_QUERY_LIMITED_INFORMATION,
        PROCESS_SYNCHRONIZE, WaitForSingleObject,
    };

    fn last_error() -> io::Error {
        io::Error::last_os_error()
    }

    fn wide(path: &Path) -> Vec<u16> {
        path.as_os_str()
            .encode_wide()
            .chain(std::iter::once(0))
            .collect()
    }

    struct Descriptor(PSECURITY_DESCRIPTOR);

    impl Drop for Descriptor {
        fn drop(&mut self) {
            // SAFETY: the pointer came from ConvertStringSecurityDescriptor... (LocalAlloc).
            unsafe {
                LocalFree(self.0);
            }
        }
    }

    fn descriptor_from_sddl(sddl: &str) -> io::Result<Descriptor> {
        let text: Vec<u16> = sddl.encode_utf16().chain(std::iter::once(0)).collect();
        let mut sd: PSECURITY_DESCRIPTOR = std::ptr::null_mut();
        // SAFETY: `text` is NUL-terminated and alive for the call; `sd` receives a LocalAlloc'd
        // pointer that `Descriptor` frees; the size out-pointer may be null.
        let ok = unsafe {
            ConvertStringSecurityDescriptorToSecurityDescriptorW(
                text.as_ptr(),
                SDDL_REVISION_1,
                &mut sd,
                std::ptr::null_mut(),
            )
        };
        if ok == 0 {
            return Err(last_error());
        }
        Ok(Descriptor(sd))
    }

    fn sid_to_string(sid: PSID) -> io::Result<String> {
        let mut text: *mut u16 = std::ptr::null_mut();
        // SAFETY: `sid` is a valid SID owned by the caller for the call; `text` receives a
        // LocalAlloc'd NUL-terminated string that is freed below.
        if unsafe { ConvertSidToStringSidW(sid, &mut text) } == 0 {
            return Err(last_error());
        }
        // SAFETY: `text` is a valid NUL-terminated UTF-16 string until LocalFree.
        let out = unsafe {
            let mut len = 0usize;
            while *text.add(len) != 0 {
                len += 1;
            }
            let s = String::from_utf16_lossy(std::slice::from_raw_parts(text, len));
            LocalFree(text.cast());
            s
        };
        Ok(out)
    }

    fn process_user_sid(process: HANDLE) -> io::Result<String> {
        let mut token: HANDLE = std::ptr::null_mut();
        // SAFETY: `process` is a valid process handle; `token` receives a handle closed below.
        if unsafe { OpenProcessToken(process, TOKEN_QUERY, &mut token) } == 0 {
            return Err(last_error());
        }
        let result = (|| {
            let mut needed = 0u32;
            // SAFETY: a size probe with a null buffer; fails with "insufficient buffer".
            unsafe {
                GetTokenInformation(token, TokenUser, std::ptr::null_mut(), 0, &mut needed);
            }
            if needed == 0 {
                return Err(last_error());
            }
            // u64 words keep the buffer aligned for TOKEN_USER.
            let mut buf = vec![0u64; (needed as usize).div_ceil(8)];
            // SAFETY: `buf` is at least `needed` bytes and aligned.
            let ok = unsafe {
                GetTokenInformation(
                    token,
                    TokenUser,
                    buf.as_mut_ptr().cast::<c_void>(),
                    (buf.len() * 8) as u32,
                    &mut needed,
                )
            };
            if ok == 0 {
                return Err(last_error());
            }
            // SAFETY: the call filled `buf` with a TOKEN_USER whose SID points into `buf`.
            let sid = unsafe { (*buf.as_ptr().cast::<TOKEN_USER>()).User.Sid };
            sid_to_string(sid)
        })();
        // SAFETY: `token` was opened above and is closed once.
        unsafe {
            CloseHandle(token);
        }
        result
    }

    /// The current user's SID as text (`S-1-5-21-...`).
    pub fn current_user_sid() -> io::Result<String> {
        // SAFETY: GetCurrentProcess returns a pseudo handle and cannot fail.
        process_user_sid(unsafe { GetCurrentProcess() })
    }

    pub fn restrict_to_owner(dir: &Path) -> io::Result<()> {
        let sid = current_user_sid()?;
        let sd = descriptor_from_sddl(&format!("D:P(A;OICI;FA;;;{sid})"))?;
        let mut present = 0;
        let mut defaulted = 0;
        let mut dacl: *mut ACL = std::ptr::null_mut();
        // SAFETY: `sd` is a valid descriptor; the out-pointers are valid; `dacl` points into `sd`.
        if unsafe { GetSecurityDescriptorDacl(sd.0, &mut present, &mut dacl, &mut defaulted) } == 0
        {
            return Err(last_error());
        }
        let path = wide(dir);
        // SAFETY: `path` is NUL-terminated and alive; `dacl` is valid while `sd` lives.
        let rc = unsafe {
            SetNamedSecurityInfoW(
                path.as_ptr(),
                SE_FILE_OBJECT,
                DACL_SECURITY_INFORMATION | PROTECTED_DACL_SECURITY_INFORMATION,
                std::ptr::null_mut(),
                std::ptr::null_mut(),
                dacl,
                std::ptr::null(),
            )
        };
        if rc != 0 {
            return Err(io::Error::from_raw_os_error(rc as i32));
        }
        Ok(())
    }

    /// The SIDs granted access by `path`'s DACL (for tests and diagnostics). A missing DACL
    /// (everyone) is reported as `"<null dacl>"`, a non-allow entry as `"<non-allow ace>"`.
    pub fn dacl_sids(path: &Path) -> io::Result<Vec<String>> {
        let name = wide(path);
        let mut dacl: *mut ACL = std::ptr::null_mut();
        let mut sd: PSECURITY_DESCRIPTOR = std::ptr::null_mut();
        // SAFETY: `name` is NUL-terminated; out-pointers are valid; `sd` is freed below.
        let rc = unsafe {
            GetNamedSecurityInfoW(
                name.as_ptr(),
                SE_FILE_OBJECT,
                DACL_SECURITY_INFORMATION,
                std::ptr::null_mut(),
                std::ptr::null_mut(),
                &mut dacl,
                std::ptr::null_mut(),
                &mut sd,
            )
        };
        if rc != 0 {
            return Err(io::Error::from_raw_os_error(rc as i32));
        }
        let guard = Descriptor(sd);
        if dacl.is_null() {
            return Ok(vec!["<null dacl>".to_owned()]);
        }
        let mut info = ACL_SIZE_INFORMATION {
            AceCount: 0,
            AclBytesInUse: 0,
            AclBytesFree: 0,
        };
        // SAFETY: `dacl` is valid while `guard` lives; `info` has the size we pass.
        let ok = unsafe {
            GetAclInformation(
                dacl,
                (&mut info as *mut ACL_SIZE_INFORMATION).cast::<c_void>(),
                std::mem::size_of::<ACL_SIZE_INFORMATION>() as u32,
                AclSizeInformation,
            )
        };
        if ok == 0 {
            return Err(last_error());
        }
        let mut sids = Vec::new();
        for index in 0..info.AceCount {
            let mut ace: *mut c_void = std::ptr::null_mut();
            // SAFETY: `index` is below AceCount; `ace` points into the ACL.
            if unsafe { GetAce(dacl, index, &mut ace) } == 0 {
                return Err(last_error());
            }
            // SAFETY: every ACE starts with an ACE_HEADER; an allow ACE is ACCESS_ALLOWED_ACE
            // whose SidStart is the first word of the trailing SID.
            let entry = unsafe {
                if (*ace.cast::<ACE_HEADER>()).AceType == 0 {
                    let sid = std::ptr::addr_of_mut!((*ace.cast::<ACCESS_ALLOWED_ACE>()).SidStart);
                    sid_to_string(sid.cast())?
                } else {
                    "<non-allow ace>".to_owned()
                }
            };
            sids.push(entry);
        }
        drop(guard);
        Ok(sids)
    }

    /// Create one instance of a byte-mode named pipe whose DACL grants only the current user.
    /// Remote clients are refused. `first` also requires that no other server already owns the name.
    pub fn create_owner_only_pipe(name: &str, first: bool) -> io::Result<NamedPipeServer> {
        let sid = current_user_sid()?;
        let sd = descriptor_from_sddl(&format!("D:P(A;;GA;;;{sid})"))?;
        let mut attrs = SECURITY_ATTRIBUTES {
            nLength: std::mem::size_of::<SECURITY_ATTRIBUTES>() as u32,
            lpSecurityDescriptor: sd.0,
            bInheritHandle: 0,
        };
        let mut options = ServerOptions::new();
        options
            .first_pipe_instance(first)
            .reject_remote_clients(true);
        // SAFETY: `attrs` is a valid SECURITY_ATTRIBUTES and `sd` outlives the call; the pipe
        // keeps its own copy of the descriptor.
        unsafe {
            options.create_with_security_attributes_raw(
                name,
                (&mut attrs as *mut SECURITY_ATTRIBUTES).cast(),
            )
        }
    }

    pub fn pipe_server_process_id(handle: RawHandle) -> io::Result<u32> {
        let mut pid = 0u32;
        // SAFETY: `handle` is a live pipe handle owned by the caller; `pid` is a valid out-pointer.
        if unsafe { GetNamedPipeServerProcessId(handle as HANDLE, &mut pid) } == 0 {
            return Err(last_error());
        }
        Ok(pid)
    }

    /// Refuse unless the process serving this pipe client handle runs as `expected` (the SID
    /// text) or, when `None`, as the current user. Fails closed when the owner cannot be read.
    pub fn check_pipe_server_owner(handle: RawHandle, expected: Option<&str>) -> io::Result<()> {
        let pid = pipe_server_process_id(handle)?;
        // SAFETY: a plain OpenProcess call; the handle is closed below.
        let process = unsafe { OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid) };
        if process.is_null() {
            return Err(last_error());
        }
        let owner = process_user_sid(process);
        // SAFETY: `process` was opened above and is closed once.
        unsafe {
            CloseHandle(process);
        }
        let owner = owner?;
        let wanted = match expected {
            Some(sid) => sid.to_owned(),
            None => current_user_sid()?,
        };
        if owner == wanted {
            Ok(())
        } else {
            Err(io::Error::new(
                io::ErrorKind::PermissionDenied,
                "the pipe is served by a process of another user",
            ))
        }
    }

    pub fn process_alive(pid: u32) -> bool {
        // SAFETY: a plain OpenProcess call; the handle is closed below.
        let process = unsafe { OpenProcess(PROCESS_SYNCHRONIZE, 0, pid) };
        if process.is_null() {
            // SAFETY: reads the calling thread's last error.
            return unsafe { GetLastError() } == ERROR_ACCESS_DENIED;
        }
        // SAFETY: `process` is a valid handle with SYNCHRONIZE access; closed once.
        unsafe {
            let waited = WaitForSingleObject(process, 0);
            CloseHandle(process);
            waited == WAIT_TIMEOUT
        }
    }
}
