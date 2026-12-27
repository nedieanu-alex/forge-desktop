//! Other apps on Linux, through AT-SPI, the accessibility bus screen readers use. Like the
//! Windows driver it sends no mouse or keyboard input and never moves the focus, so it works on
//! X11 and on Wayland.

use std::collections::{BTreeMap, HashMap};
use std::os::unix::fs::{MetadataExt, PermissionsExt};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, Instant};

use atspi_common::{Role as At, State};
use enumflags2::BitFlags;
use zbus::blocking::Connection;
use zbus::blocking::connection::Builder;
use zbus::zvariant::{DynamicType, OwnedObjectPath, OwnedValue, Type};

use crate::rules::is_secret;
use crate::types::{
    Can, Elevation, PcApp, PcAppId, PcControl, PcDriver, PcError, PcLook, PcPlace, PcRef, PcStep,
    PcTree, Role,
};
use crate::worker::{Go, Worker};
use crate::{LABEL_CHARS, MAX_ROWS, VALUE_CHARS};

const CALL_LIMIT: Duration = Duration::from_secs(2);
const READ_LIMIT: Duration = Duration::from_secs(10);
const WALK_LIMIT: Duration = Duration::from_secs(6);
const STEP_LIMIT: Duration = Duration::from_secs(8);
const PERSON_MS: u64 = 2_000;
const MAX_VISITED: usize = 4_000;
/// Everything asked about the open apps, however many there are.
const SHOWN_LIMIT: Duration = Duration::from_secs(4);
const MAX_APPS: usize = 200;
const MAX_WINDOWS: usize = 100;
/// Children of one control, and controls waiting to be looked at. A reply itself is bounded
/// only by zbus, at 128 MiB.
const MAX_CHILDREN: usize = MAX_VISITED;
const MASKS: [char; 3] = ['\u{25cf}', '\u{2022}', '*'];
const MAX_DEPTH: u8 = 40;
const MAX_CLIMB: usize = 60;
const MAX_DIALOG_TEXTS: usize = 60;
const MAX_DIALOG_PARTS: usize = 2_000;
const DIALOG_TEXT_CHARS: usize = 2_000;
const LABELLED_BY: u32 = 2;

const ACCESSIBLE: &str = "org.a11y.atspi.Accessible";
const ACTION: &str = "org.a11y.atspi.Action";
const TEXT: &str = "org.a11y.atspi.Text";
const EDITABLE: &str = "org.a11y.atspi.EditableText";
const SELECTION: &str = "org.a11y.atspi.Selection";
const PROPERTIES: &str = "org.freedesktop.DBus.Properties";
const REGISTRY: &str = "org.a11y.atspi.Registry";
const ROOT_PATH: &str = "/org/a11y/atspi/accessible/root";
const NULL_PATH: &str = "/org/a11y/atspi/null";

const INSTALL: &str = "the accessibility service (at-spi2-core) is not on this computer or did not \
     start; install it (the package is at-spi2-core on Ubuntu, Debian, Fedora and Arch), then \
     sign out and in again";
const SWITCH_ON: &str = "no app is listed because accessibility is switched off; the user turns it \
     on (GNOME: gsettings set org.gnome.desktop.interface toolkit-accessibility true; KDE: System \
     Settings, Accessibility), then closes and opens the app";

const INTERPRETERS: &[&str] = &[
    "python",
    "perl",
    "ruby",
    "node",
    "nodejs",
    "cjs",
    "qml",
    "php",
    "gjs",
    "gjs-console",
    "bash",
    "sh",
    "dash",
    "lua",
    "luajit",
    "dotnet",
    "wish",
    "tclsh",
    "guile",
    "deno",
    "bun",
];

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
struct Node {
    bus: String,
    path: String,
}

type Reference = (String, OwnedObjectPath);

fn node_of((bus, path): Reference) -> Option<Node> {
    let path = path.as_str().to_owned();
    (path != NULL_PATH && !bus.is_empty()).then_some(Node { bus, path })
}

fn failed(err: zbus::Error) -> PcError {
    match err {
        zbus::Error::InputOutput(io) if io.kind() == std::io::ErrorKind::TimedOut => PcError::Hung,
        zbus::Error::MethodError(name, _, _) => match name.as_str() {
            "org.freedesktop.DBus.Error.ServiceUnknown"
            | "org.freedesktop.DBus.Error.NameHasNoOwner"
            | "org.freedesktop.DBus.Error.UnknownObject"
            | "org.freedesktop.DBus.Error.Disconnected" => PcError::Gone,
            other => method_error(other),
        },
        other => {
            tracing::warn!(err = %other, "the accessibility bus failed");
            PcError::Failed("the accessibility bus failed".to_owned())
        }
    }
}

/// The program chooses the name of its own error, so the name is logged and never shown.
fn method_error(name: &str) -> PcError {
    match name {
        "org.freedesktop.DBus.Error.NoReply" | "org.freedesktop.DBus.Error.Timeout" => {
            PcError::Hung
        }
        "org.freedesktop.DBus.Error.UnknownMethod"
        | "org.freedesktop.DBus.Error.UnknownInterface"
        | "org.freedesktop.DBus.Error.NotSupported" => PcError::NotPossible,
        other => {
            tracing::warn!(error = ?other, "a program answered with an error");
            PcError::Failed("it answered with an error".to_owned())
        }
    }
}

/// The first `limit` of them, and whether that left any out.
fn bounded<T>(mut all: Vec<T>, limit: usize) -> (Vec<T>, bool) {
    let cut = all.len() > limit;
    all.truncate(limit);
    (all, cut)
}

/// The accessibility bus of this session, and the session bus it was found on.
struct Tree {
    a11y: Connection,
    session: Connection,
}

impl Tree {
    fn open() -> Result<Tree, PcError> {
        let session = Builder::session()
            .and_then(|builder| builder.method_timeout(CALL_LIMIT).build())
            .map_err(|_| PcError::Unavailable {
                why: "there is no D-Bus session here, so other apps cannot be reached".to_owned(),
            })?;
        let off = |_| PcError::Unavailable {
            why: INSTALL.to_owned(),
        };
        let address: String = session
            .call_method(
                Some("org.a11y.Bus"),
                "/org/a11y/bus",
                Some("org.a11y.Bus"),
                "GetAddress",
                &(),
            )
            .and_then(|reply| reply.body().deserialize())
            .map_err(off)?;
        let a11y = Builder::address(address.as_str())
            .and_then(|builder| builder.method_timeout(CALL_LIMIT).build())
            .map_err(off)?;
        Ok(Tree { a11y, session })
    }

    fn call<B, R>(&self, node: &Node, iface: &str, method: &str, body: &B) -> Result<R, PcError>
    where
        B: serde::Serialize + DynamicType,
        R: for<'a> serde::Deserialize<'a> + Type,
    {
        self.a11y
            .call_method(
                Some(node.bus.as_str()),
                node.path.as_str(),
                Some(iface),
                method,
                body,
            )
            .and_then(|reply| reply.body().deserialize())
            .map_err(failed)
    }

    fn property<R: TryFrom<OwnedValue>>(
        &self,
        node: &Node,
        iface: &str,
        name: &str,
    ) -> Result<R, PcError> {
        let value: OwnedValue = self.call(node, PROPERTIES, "Get", &(iface, name))?;
        R::try_from(value).map_err(|_| PcError::Failed(format!("{name} has an unknown shape")))
    }

    fn text_property(&self, node: &Node, name: &str) -> Result<String, PcError> {
        match self.property::<String>(node, ACCESSIBLE, name) {
            Err(PcError::Failed(_) | PcError::NotPossible) => Ok(String::new()),
            other => other,
        }
    }

    /// The children, and whether there were more than are looked at.
    fn children(&self, node: &Node) -> Result<(Vec<Node>, bool), PcError> {
        let found: Vec<Reference> = self.call(node, ACCESSIBLE, "GetChildren", &())?;
        let (found, cut) = bounded(found, MAX_CHILDREN);
        Ok((found.into_iter().filter_map(node_of).collect(), cut))
    }

    /// All the children, where leaving any out could hide what forbids a step.
    fn all_children(&self, node: &Node) -> Result<Vec<Node>, PcError> {
        match self.children(node)? {
            (all, false) => Ok(all),
            (_, true) => Err(PcError::NotPossible),
        }
    }

    fn role(&self, node: &Node) -> Result<At, PcError> {
        let role: u32 = self.call(node, ACCESSIBLE, "GetRole", &())?;
        Ok(At::try_from(role).unwrap_or(At::Unknown))
    }

    fn states(&self, node: &Node) -> Result<BitFlags<State>, PcError> {
        let words: Vec<u32> = self.call(node, ACCESSIBLE, "GetState", &())?;
        let low = u64::from(words.first().copied().unwrap_or(0));
        let high = u64::from(words.get(1).copied().unwrap_or(0));
        Ok(BitFlags::from_bits_truncate(low | (high << 32)))
    }

    fn interfaces(&self, node: &Node) -> Result<Vec<String>, PcError> {
        self.call(node, ACCESSIBLE, "GetInterfaces", &())
    }

    fn parent(&self, node: &Node) -> Result<Option<Node>, PcError> {
        let value: OwnedValue = self.call(node, PROPERTIES, "Get", &(ACCESSIBLE, "Parent"))?;
        Ok(<(String, OwnedObjectPath)>::try_from(value)
            .ok()
            .and_then(node_of))
    }

    /// The accessible name, or the words of the label that names it.
    fn name(&self, node: &Node) -> Result<String, PcError> {
        let own = self.text_property(node, "Name")?;
        if !own.trim().is_empty() {
            return Ok(own);
        }
        let relations: Vec<(u32, Vec<Reference>)> =
            match self.call(node, ACCESSIBLE, "GetRelationSet", &()) {
                Err(PcError::Failed(_) | PcError::NotPossible) => Vec::new(),
                other => other?,
            };
        for (kind, targets) in relations {
            if kind != LABELLED_BY {
                continue;
            }
            if let Some(label) = targets.into_iter().filter_map(node_of).next() {
                return self.text_property(&label, "Name");
            }
        }
        Ok(own)
    }

    fn character_count(&self, node: &Node) -> Result<usize, PcError> {
        let count: i32 = self.property(node, TEXT, "CharacterCount")?;
        Ok(usize::try_from(count).unwrap_or(0))
    }

    fn shown_text(&self, node: &Node, limit: usize) -> Result<String, PcError> {
        let end = i32::try_from(self.character_count(node)?.min(limit + 1)).unwrap_or(i32::MAX);
        self.call(node, TEXT, "GetText", &(0_i32, end))
    }

    fn action_names(&self, node: &Node) -> Result<Vec<String>, PcError> {
        let count: i32 = self.property(node, ACTION, "NActions")?;
        (0..count.clamp(0, 16))
            .map(|n| {
                self.call::<_, String>(node, ACTION, "GetName", &(n,))
                    .map(|name| name.to_lowercase())
            })
            .collect()
    }

    fn registry_apps(&self) -> Result<Vec<Node>, PcError> {
        let registry = Node {
            bus: REGISTRY.to_owned(),
            path: ROOT_PATH.to_owned(),
        };
        Ok(bounded(self.children(&registry)?.0, MAX_APPS).0)
    }

    fn pid(&self, bus: &str) -> Option<u32> {
        self.a11y
            .call_method(
                Some("org.freedesktop.DBus"),
                "/org/freedesktop/DBus",
                Some("org.freedesktop.DBus"),
                "GetConnectionUnixProcessID",
                &(bus,),
            )
            .and_then(|reply| reply.body().deserialize())
            .ok()
    }

    fn switched_on(&self) -> bool {
        let value: Option<OwnedValue> = self
            .session
            .call_method(
                Some("org.a11y.Bus"),
                "/org/a11y/bus",
                Some(PROPERTIES),
                "Get",
                &("org.a11y.Status", "IsEnabled"),
            )
            .and_then(|reply| reply.body().deserialize())
            .ok();
        value.and_then(|value| bool::try_from(value).ok()) != Some(false)
    }

    /// Every running app that shows a window, with its windows; with `only`, that process
    /// alone, and no other program is asked anything.
    fn shown(&self, only: Option<u32>) -> Result<BTreeMap<u32, Shown>, PcError> {
        let end = Instant::now() + SHOWN_LIMIT;
        let mut by_pid: BTreeMap<u32, Shown> = BTreeMap::new();
        for app in self.registry_apps()? {
            if Instant::now() > end {
                if only.is_some() {
                    return Err(PcError::Hung);
                }
                break;
            }
            // The bus daemon says whose connection it is, not the program.
            let Some(pid) = self.pid(&app.bus) else {
                continue;
            };
            if only.is_some_and(|only| only != pid) {
                continue;
            }
            // One app that does not answer must not hide all the others.
            let Ok((children, _)) = self.children(&app) else {
                continue;
            };
            let windows: Vec<Node> = bounded(children, MAX_WINDOWS)
                .0
                .into_iter()
                .filter(|window| {
                    self.states(window)
                        .is_ok_and(|states| states.contains(State::Showing))
                })
                .collect();
            if windows.is_empty() {
                continue;
            }
            let shown = by_pid.entry(pid).or_default();
            if shown.name.is_empty() {
                shown.name = self.text_property(&app, "Name").unwrap_or_default();
            }
            shown.windows.extend(windows);
        }
        Ok(by_pid)
    }

    /// Whether a terminal is among the controls; `None` when they could not all be looked at.
    fn has_terminal(&self, windows: &[Node], end: Instant) -> Option<bool> {
        let mut stack: Vec<Node> = windows.to_vec();
        let mut visited = 0;
        while let Some(node) = stack.pop() {
            visited += 1;
            if visited > MAX_VISITED || Instant::now() > end {
                return None;
            }
            match self.role(&node) {
                Ok(At::Terminal) => return Some(true),
                Err(PcError::Gone) => continue,
                Err(_) => return None,
                Ok(_) => {}
            }
            match self.all_children(&node) {
                Ok(children) if stack.len() + children.len() <= MAX_VISITED => {
                    stack.extend(children);
                }
                Err(PcError::Gone) => {}
                _ => return None,
            }
        }
        Some(false)
    }
}

#[derive(Default)]
struct Shown {
    name: String,
    windows: Vec<Node>,
}

/// What /proc says about a process.
struct Process {
    exe: PathBuf,
    started: u64,
    elevation: Elevation,
    program: Option<Program>,
}

/// What a process runs.
#[derive(Debug, PartialEq, Eq)]
struct Program {
    /// As it was asked for, which is what the person knows it by.
    name: String,
    /// The file that name leads to.
    file: String,
    script: Option<PathBuf>,
}

impl Process {
    /// What tells this program from another one the same process may turn into.
    fn judged(&self) -> String {
        match &self.program {
            Some(Program {
                script: Some(script),
                ..
            }) => script.display().to_string(),
            Some(program) => program.name.clone(),
            None => String::new(),
        }
    }
}

fn start_time(stat: &str) -> Option<u64> {
    // The program name is in parentheses and may hold spaces; field 22 counts from after it.
    let (_, rest) = stat.rsplit_once(')')?;
    rest.split_whitespace().nth(19)?.parse().ok()
}

/// The rights a process holds: its user and group, real and effective, and its capabilities.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Rights {
    user: (u32, u32),
    group: (u32, u32),
    capabilities: u64,
}

fn rights(status: &str) -> Option<Rights> {
    let field = |name: &str| {
        status
            .lines()
            .find_map(|line| line.strip_prefix(name))
            .map(str::split_whitespace)
    };
    let pair = |name: &str| {
        let mut ids = field(name)?.map(str::parse::<u32>);
        Some((ids.next()?.ok()?, ids.next()?.ok()?))
    };
    Some(Rights {
        user: pair("Uid:")?,
        group: pair("Gid:")?,
        capabilities: u64::from_str_radix(field("CapPrm:")?.next()?, 16).ok()?,
    })
}

/// `raises` is whether the program's file is set to run with another user's or group's rights.
fn elevation_of(theirs: Option<Rights>, ours: Option<Rights>, raises: bool) -> Elevation {
    let (Some(theirs), Some(ours)) = (theirs, ours) else {
        return Elevation::Unknown;
    };
    let me = ours.user.0;
    let same = theirs.user == (me, me)
        && theirs.group == (ours.group.0, ours.group.0)
        && theirs.capabilities & !ours.capabilities == 0;
    if same && me != 0 && !raises {
        Elevation::Normal
    } else {
        Elevation::Elevated
    }
}

fn status_rights(pid: &str) -> Option<Rights> {
    rights(&std::fs::read_to_string(format!("/proc/{pid}/status")).ok()?)
}

fn process(pid: u32) -> Option<Process> {
    let stat = std::fs::read_to_string(format!("/proc/{pid}/stat")).ok()?;
    let exe = std::fs::read_link(format!("/proc/{pid}/exe")).unwrap_or_default();
    let raises = std::fs::metadata(format!("/proc/{pid}/exe"))
        .is_ok_and(|file| file.permissions().mode() & 0o6000 != 0);
    let folder = std::fs::read_link(format!("/proc/{pid}/cwd")).unwrap_or_default();
    Some(Process {
        program: program_of(&exe, &arguments(pid), &folder),
        exe,
        started: start_time(&stat)?,
        elevation: elevation_of(
            status_rights(&pid.to_string()),
            status_rights("self"),
            raises,
        ),
    })
}

fn file_name(path: &str) -> &str {
    path.rsplit('/').next().unwrap_or(path)
}

/// The program a process runs: for an interpreter the script it was given, so that a tool
/// written in Python is judged by its own name. An interpreter counts only as
/// `interpreter script`: an option before the script may take its own word for a value, or
/// load other code, so `None`.
fn program_of(exe: &Path, arguments: &[String], folder: &Path) -> Option<Program> {
    let exe_name = file_name(exe.to_str()?).to_lowercase();
    let base = exe_name.trim_end_matches(|c: char| c.is_ascii_digit() || c == '.');
    let plain = |name: String, script: Option<PathBuf>| {
        let file = match &script {
            Some(script) => file_name(script.to_str()?).to_lowercase(),
            None => name.clone(),
        };
        (!name.is_empty() && !file.is_empty()).then_some(Program { name, file, script })
    };
    if !INTERPRETERS.contains(&base) && !base.starts_with("pypy") && !base.starts_with("php-") {
        return plain(exe_name, None);
    }
    let script = arguments.get(1).filter(|word| !word.starts_with('-'))?;
    // `deno run`, `bun x`, `dotnet watch`: a subcommand has no file ending and names nothing.
    if matches!(base, "deno" | "bun" | "dotnet") && Path::new(script).extension().is_none() {
        return None;
    }
    let path = folder.join(script);
    let path = std::fs::canonicalize(&path).unwrap_or(path);
    plain(file_name(script).to_lowercase(), Some(path))
}

/// The folder of a file the user could put another program in: one that, or one above it,
/// is not root's alone to write.
fn writable_folder(file: &Path) -> Option<PathBuf> {
    let safe = file.ancestors().all(|path| {
        std::fs::metadata(path).is_ok_and(|at| at.uid() == 0 && at.mode() & 0o022 == 0)
    });
    (!safe).then(|| file.parent().unwrap_or(file).to_path_buf())
}

/// Where another program could be put under this one's name: the folder of the file that runs,
/// or of the script it was given.
fn loose_folder(exe: &Path, script: Option<&Path>) -> Option<PathBuf> {
    writable_folder(exe).or_else(|| script.and_then(writable_folder))
}

fn arguments(pid: u32) -> Vec<String> {
    std::fs::read(format!("/proc/{pid}/cmdline"))
        .unwrap_or_default()
        .split(|byte| *byte == 0)
        .filter(|part| !part.is_empty())
        .map(|part| String::from_utf8_lossy(part).into_owned())
        .collect()
}

/// A desktop entry's program that opens web links: its name, and the file it leads to.
#[derive(Debug)]
struct Opener {
    name: String,
    file: Option<PathBuf>,
}

/// The program named on the `Exec` line of a desktop entry that opens web links.
fn link_program(entry: &str) -> Option<String> {
    let value = |key: &str| {
        entry
            .lines()
            .find_map(|line| line.strip_prefix(key))
            .map(str::trim)
    };
    let types = value("MimeType=")?;
    if !types
        .split(';')
        .any(|kind| kind == "x-scheme-handler/http" || kind == "x-scheme-handler/https")
    {
        return None;
    }
    let command = value("Exec=")?;
    command
        .split_whitespace()
        .map(|part| part.trim_matches('"'))
        .find(|part| file_name(part) != "env" && !part.contains('='))
        .map(str::to_owned)
}

fn opener(command: &str) -> Opener {
    let found = if command.contains('/') {
        Some(PathBuf::from(command))
    } else {
        std::env::var_os("PATH").and_then(|path| {
            std::env::split_paths(&path)
                .map(|folder| folder.join(command))
                .find(|file| file.is_file())
        })
    };
    Opener {
        name: file_name(command).to_lowercase(),
        file: found.and_then(|file| std::fs::canonicalize(file).ok()),
    }
}

fn link_openers() -> Vec<Opener> {
    let home = std::env::var_os("XDG_DATA_HOME")
        .map(PathBuf::from)
        .or_else(|| std::env::var_os("HOME").map(|home| Path::new(&home).join(".local/share")));
    let shared = std::env::var("XDG_DATA_DIRS")
        .ok()
        .filter(|dirs| !dirs.is_empty())
        .unwrap_or_else(|| "/usr/local/share:/usr/share".to_owned());
    home.into_iter()
        .chain(shared.split(':').map(PathBuf::from))
        .filter_map(|dir| std::fs::read_dir(dir.join("applications")).ok())
        .flatten()
        .flatten()
        .filter(|file| file.path().extension().is_some_and(|ext| ext == "desktop"))
        .filter_map(|file| std::fs::read_to_string(file.path()).ok())
        .filter_map(|entry| link_program(&entry))
        .map(|command| opener(&command))
        .collect()
}

/// A program's name without what a package adds to it.
fn bare(name: &str) -> &str {
    ["-stable", "-bin", "-browser", ".sh"]
        .iter()
        .fold(name, |name, added| name.strip_suffix(added).unwrap_or(name))
}

/// A folder that holds one app's own files, not everybody's programs.
fn of_one_app(folder: &Path) -> bool {
    let shared = [
        "/bin",
        "/sbin",
        "/usr/bin",
        "/usr/sbin",
        "/usr/games",
        "/usr/lib",
        "/usr/libexec",
        "/usr/local/bin",
        "/usr/share",
        "/opt",
        "/snap/bin",
    ];
    !shared.iter().any(|path| folder == Path::new(path)) && !folder.ends_with(".local/bin")
}

/// Whether the running program is one of those that open web links, by name, by file, or by
/// standing in the same folder of its own (a wrapper script beside the program it starts).
fn opens_links(openers: &[Opener], exe: &Path, names: &[&str]) -> bool {
    openers.iter().any(|opener| {
        names.iter().any(|name| bare(name) == bare(&opener.name))
            || opener.file.as_deref().is_some_and(|file| {
                file == exe
                    || file
                        .parent()
                        .is_some_and(|folder| of_one_app(folder) && exe.parent() == Some(folder))
            })
    })
}

fn facts(
    tree: &Tree,
    openers: &[Opener],
    pid: u32,
    shown: &Shown,
    process: Process,
    end: Instant,
) -> PcApp {
    let judged = process.judged();
    let end = end.min(Instant::now() + CALL_LIMIT);
    let terminal = tree.has_terminal(&shown.windows, end);
    let program = process.program.as_ref();
    let names: Vec<&str> = program
        .map(|program| vec![program.name.as_str(), program.file.as_str()])
        .unwrap_or_default();
    let loose = loose_folder(
        &process.exe,
        program.and_then(|program| program.script.as_deref()),
    );
    PcApp {
        name: program.map_or_else(|| shown.name.clone(), |program| program.name.clone()),
        original: program.map(|program| program.file.clone()),
        opens_links: opens_links(openers, &process.exe, &names),
        windows: u32::try_from(shown.windows.len()).unwrap_or(u32::MAX),
        elevation: process.elevation,
        console: terminal == Some(true),
        loose,
        refused: terminal
            .is_none()
            .then_some("a program too large or too slow to check for a terminal"),
        id: PcAppId {
            pid,
            started: process.started,
            exe: process.exe,
            judged,
        },
    }
}

fn same_process(app: &PcAppId) -> Result<Process, PcError> {
    process(app.pid)
        .filter(|now| {
            now.started == app.started && now.exe == app.exe && now.judged() == app.judged
        })
        .ok_or(PcError::Gone)
}

fn role_of(role: At, editable: bool) -> Role {
    match role {
        At::Frame | At::Window => Role::Window,
        At::Dialog | At::Alert | At::FileChooser | At::ColorChooser | At::FontChooser => {
            Role::Dialog
        }
        At::Button | At::ToggleButton => Role::Button,
        At::PushButtonMenu => Role::SplitButton,
        At::CheckBox | At::CheckMenuItem => Role::CheckBox,
        At::RadioButton | At::RadioMenuItem => Role::RadioButton,
        At::PageTab => Role::Tab,
        At::Menu | At::PopupMenu => Role::Menu,
        At::MenuItem | At::TearoffMenuItem => Role::MenuItem,
        At::List | At::ListBox => Role::List,
        At::ListItem => Role::ListItem,
        At::Tree | At::TreeTable => Role::Tree,
        At::TreeItem => Role::TreeItem,
        At::Table => Role::Table,
        At::TableRow | At::TableCell => Role::Row,
        At::Header
        | At::ColumnHeader
        | At::RowHeader
        | At::TableColumnHeader
        | At::TableRowHeader => Role::Header,
        At::Entry | At::Editbar | At::PasswordText => Role::Edit,
        At::Text if editable => Role::Edit,
        At::DocumentFrame
        | At::DocumentText
        | At::DocumentWeb
        | At::DocumentEmail
        | At::DocumentSpreadsheet
        | At::DocumentPresentation => Role::Document,
        At::ComboBox => Role::ComboBox,
        At::SpinButton => Role::Number,
        At::Slider => Role::Slider,
        At::ProgressBar | At::LevelBar => Role::Progress,
        At::Link => Role::Link,
        At::Label | At::Static | At::Text | At::Heading | At::Paragraph => Role::Text,
        At::Image | At::Icon => Role::Image,
        At::Panel | At::Filler | At::Section | At::Grouping | At::Form => Role::Group,
        _ => Role::Other,
    }
}

/// The action that stands for pressing a control.
fn press_action(names: &[String]) -> Option<usize> {
    ["click", "press", "activate", "jump", "toggle"]
        .iter()
        .find_map(|wanted| names.iter().position(|name| name == wanted))
}

fn open_action(names: &[String]) -> Option<usize> {
    // Not "activate": that may follow a link or press a button, and opening is not checked
    // for either.
    ["expand or contract", "expand or collapse"]
        .iter()
        .find_map(|wanted| names.iter().position(|name| name == wanted))
}

struct Read {
    row: PcControl,
    states: BitFlags<State>,
    at_role: At,
}

impl Tree {
    fn control(
        &self,
        node: &Node,
        at: PcRef,
        depth: u8,
        in_a_selection: bool,
    ) -> Result<Read, PcError> {
        let at_role = self.role(node)?;
        let states = self.states(node)?;
        let interfaces = self.interfaces(node)?;
        let has = |iface: &str| interfaces.iter().any(|known| known == iface);
        let editable = states.contains(State::Editable);
        let role = role_of(at_role, editable);
        let names = if has(ACTION) {
            self.action_names(node)?
        } else {
            Vec::new()
        };
        let toggles = matches!(at_role, At::CheckBox | At::CheckMenuItem | At::ToggleButton);
        let expandable = states.contains(State::Expandable);
        let selectable = states.contains(State::Selectable) && in_a_selection;
        let mut password = at_role == At::PasswordText;
        let value_chars = if role.holds_text() && has(TEXT) && !password {
            let count = self.character_count(node)?;
            // A hidden field some toolkits give no password role still shows only dots.
            password = count > 0 && masked(&self.shown_text(node, count.min(8) - 1)?);
            (!password).then_some(count.min(VALUE_CHARS))
        } else {
            None
        };
        let on = if toggles || at_role == At::RadioButton || at_role == At::RadioMenuItem {
            Some(states.intersects(State::Checked | State::Pressed))
        } else if expandable {
            Some(states.contains(State::Expanded))
        } else if selectable {
            Some(states.contains(State::Selected))
        } else {
            None
        };
        let mut name = self.name(node)?;
        if name.trim().is_empty() && matches!(role, Role::ListItem | Role::TreeItem | Role::Row) {
            name = self.words_inside(node)?;
        }
        let row = PcControl {
            at,
            depth,
            role,
            name: cut(&name, LABEL_CHARS + 1),
            id: cut(&self.text_property(node, "AccessibleId")?, LABEL_CHARS + 1),
            class: String::new(),
            help: cut(&self.text_property(node, "Description")?, LABEL_CHARS + 1),
            enabled: states.contains(State::Enabled) && states.contains(State::Sensitive),
            password,
            value_chars,
            many_lines: states.contains(State::MultiLine),
            on,
            can: Can {
                press: press_action(&names).is_some() && !role.holds_text(),
                set_text: has(EDITABLE) && editable,
                toggle: toggles && press_action(&names).is_some(),
                select: selectable,
                expand: expandable && open_action(&names).is_some(),
            },
        };
        Ok(Read {
            row,
            states,
            at_role,
        })
    }

    /// An item of a list is often unnamed, with its words in the labels inside it.
    fn words_inside(&self, node: &Node) -> Result<String, PcError> {
        let mut words = Vec::new();
        for child in self.children(node)?.0.into_iter().take(4) {
            if matches!(self.role(&child)?, At::Label | At::Static | At::Heading) {
                words.push(self.text_property(&child, "Name")?);
            }
        }
        Ok(words.join(" ").trim().to_owned())
    }

    fn selects(&self, node: &Node) -> bool {
        self.interfaces(node)
            .is_ok_and(|all| all.iter().any(|iface| iface == SELECTION))
    }
}

fn masked(shown: &str) -> bool {
    !shown.is_empty() && shown.chars().all(|c| MASKS.contains(&c))
}

fn cut(text: &str, limit: usize) -> String {
    text.chars().take(limit).collect()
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

struct Kept {
    app: PcAppId,
    row: PcControl,
    node: Node,
    in_a_selection: bool,
}

struct Reader {
    tree: Tree,
    refs: Vec<Kept>,
    refs_epoch: u64,
}

fn start() -> Result<Reader, PcError> {
    Ok(Reader {
        tree: Tree::open()?,
        refs: Vec::new(),
        refs_epoch: 0,
    })
}

impl Reader {
    fn shown(&self, pid: u32) -> Result<Shown, PcError> {
        self.tree
            .shown(Some(pid))?
            .remove(&pid)
            .ok_or(PcError::Gone)
    }

    fn apps(&self) -> Result<Vec<PcApp>, PcError> {
        let shown = self.tree.shown(None)?;
        if shown.is_empty() && !self.tree.switched_on() {
            return Err(PcError::Unavailable {
                why: SWITCH_ON.to_owned(),
            });
        }
        let openers = link_openers();
        let end = Instant::now() + SHOWN_LIMIT;
        Ok(shown
            .iter()
            .filter_map(|(pid, shown)| {
                let process = process(*pid)?;
                Some(facts(&self.tree, &openers, *pid, shown, process, end))
            })
            .collect())
    }

    fn app(&self, app: &PcAppId) -> Result<PcApp, PcError> {
        let process = same_process(app)?;
        let shown = self.shown(app.pid)?;
        let end = Instant::now() + CALL_LIMIT;
        Ok(facts(
            &self.tree,
            &link_openers(),
            app.pid,
            &shown,
            process,
            end,
        ))
    }

    fn read(&mut self, app: &PcAppId, find: Option<&str>, epoch: u64) -> Result<PcTree, PcError> {
        self.refs.clear();
        self.refs_epoch = epoch;
        same_process(app)?;
        let find = find.map(str::to_lowercase);
        let end = Instant::now() + WALK_LIMIT;
        let mut tree = PcTree::default();
        let mut visited = 0;
        let mut owners: HashMap<String, Option<u32>> = HashMap::new();
        let mut stack: Vec<(Node, u8, bool)> = self
            .shown(app.pid)?
            .windows
            .into_iter()
            .rev()
            .map(|window| (window, 0, false))
            .collect();
        while let Some((node, depth, in_a_selection)) = stack.pop() {
            visited += 1;
            if tree.rows.len() >= MAX_ROWS || visited > MAX_VISITED || Instant::now() > end {
                tree.more = true;
                break;
            }
            // Embedded content of another process is not part of the approved app.
            let owner = *owners
                .entry(node.bus.clone())
                .or_insert_with(|| self.tree.pid(&node.bus));
            if owner != Some(app.pid) {
                continue;
            }
            let at = PcRef(u32::try_from(self.refs.len() + 1).unwrap_or(u32::MAX));
            let read = match self.tree.control(&node, at, depth, in_a_selection) {
                Ok(read) => read,
                // A control that left while the list was read.
                Err(PcError::Gone | PcError::NotPossible) => continue,
                Err(err) => return Err(err),
            };
            if !read.states.contains(State::Showing) || read.at_role == At::Terminal {
                continue;
            }
            let row = read.row;
            if row.password || is_secret(&row) {
                continue;
            }
            let text_field = row.can.set_text && row.role != Role::ComboBox;
            if depth < MAX_DEPTH && !text_field && row.role != Role::Edit {
                let selects = self.tree.selects(&node);
                let (children, cut) = self.tree.children(&node)?;
                let (children, over) = bounded(children, MAX_VISITED.saturating_sub(stack.len()));
                tree.more |= cut || over;
                stack.extend(
                    children
                        .into_iter()
                        .rev()
                        .map(|child| (child, depth + 1, selects)),
                );
            }
            let asked = find.as_ref().is_none_or(|find| {
                row.name.to_lowercase().contains(find) || row.role.word().contains(find)
            });
            if asked && worth_a_row(&row) {
                self.refs.push(Kept {
                    app: app.clone(),
                    row: row.clone(),
                    node,
                    in_a_selection,
                });
                tree.rows.push(row);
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

    fn fresh(&self, app: &PcAppId, at: PcRef, epoch: u64) -> Result<(Node, PcControl), PcError> {
        same_process(app)?;
        let kept = self.kept(app, at, epoch)?;
        if self.tree.pid(&kept.node.bus) != Some(app.pid) {
            return Err(PcError::Stale(at));
        }
        let now = match self.tree.control(&kept.node, at, 0, kept.in_a_selection) {
            Ok(read) if read.states.contains(State::Showing) => read.row,
            Ok(_) | Err(PcError::Gone | PcError::NotPossible) => return Err(PcError::Stale(at)),
            Err(err) => return Err(err),
        };
        if !now.is_still(&kept.row) {
            return Err(PcError::Stale(at));
        }
        Ok((kept.node.clone(), now))
    }

    /// Whether any part of the app asks for a password or picks a file. An app too large to
    /// look through is one where neither can be ruled out.
    fn looks_around(&self, app: &PcAppId, place: &mut PcPlace) -> Result<(), PcError> {
        let end = Instant::now() + WALK_LIMIT;
        let mut stack = self.shown(app.pid)?.windows;
        let mut visited = 0;
        while let Some(node) = stack.pop() {
            visited += 1;
            if visited > MAX_VISITED || Instant::now() > end {
                return Err(PcError::NotPossible);
            }
            let role = match self.tree.role(&node) {
                Err(PcError::Gone) => continue,
                other => other?,
            };
            if matches!(role, At::PasswordText | At::FileChooser | At::DirectoryPane) {
                let showing = self.tree.states(&node)?.contains(State::Showing);
                place.asks_password |= showing && role == At::PasswordText;
                place.picks_file |= showing && role != At::PasswordText;
            }
            stack.extend(self.tree.all_children(&node)?);
            if stack.len() > MAX_VISITED {
                return Err(PcError::NotPossible);
            }
        }
        Ok(())
    }

    fn place(&self, app: &PcAppId, node: &Node) -> Result<PcPlace, PcError> {
        let mut place = PcPlace::default();
        self.looks_around(app, &mut place)?;
        let mut at = node.clone();
        for _ in 0..MAX_CLIMB {
            if self.tree.pid(&at.bus) != Some(app.pid) {
                return Ok(place);
            }
            let role = self.tree.role(&at)?;
            let is_dialog = match role_of(role, false) {
                Role::Dialog => true,
                Role::Menu | Role::List => false,
                _ => self.tree.states(&at)?.contains(State::Modal),
            };
            if is_dialog {
                let (texts, words) = self.texts(&at)?;
                place.dialog_text = texts;
                place.silent_dialog = !words;
                return Ok(place);
            }
            if matches!(role, At::Frame | At::Window | At::Application) {
                return Ok(place);
            }
            match self.tree.parent(&at)? {
                Some(parent) => at = parent,
                None => return Ok(place),
            }
        }
        Err(PcError::NotPossible)
    }

    fn texts(&self, dialog: &Node) -> Result<(Vec<String>, bool), PcError> {
        let mut texts = vec![cut(&self.tree.name(dialog)?, DIALOG_TEXT_CHARS)];
        let mut words = false;
        let mut stack = self.tree.all_children(dialog)?;
        let mut visited = 0;
        while let Some(node) = stack.pop() {
            visited += 1;
            if visited > MAX_DIALOG_PARTS {
                return Err(PcError::NotPossible);
            }
            let role = self.tree.role(&node)?;
            if matches!(role, At::ScrollBar | At::MenuBar)
                || matches!(
                    role_of(role, false),
                    Role::Button | Role::SplitButton | Role::Menu | Role::MenuItem
                )
            {
                continue;
            }
            stack.extend(self.tree.all_children(&node)?);
            if stack.len() > MAX_DIALOG_PARTS {
                return Err(PcError::NotPossible);
            }
            let name = self.tree.text_property(&node, "Name")?;
            let holds_text = self.tree.interfaces(&node)?.iter().any(|i| i == TEXT);
            let shown = if holds_text && role != At::PasswordText {
                Some(self.tree.shown_text(&node, DIALOG_TEXT_CHARS)?)
            } else {
                None
            };
            for text in [Some(name), shown].into_iter().flatten() {
                if text.chars().count() > DIALOG_TEXT_CHARS {
                    return Err(PcError::NotPossible);
                }
                if text.chars().any(char::is_alphanumeric) {
                    words |= role != At::CheckBox;
                    texts.push(text);
                }
            }
            if texts.len() > MAX_DIALOG_TEXTS {
                return Err(PcError::NotPossible);
            }
        }
        Ok((texts, words))
    }

    fn look(&self, app: &PcAppId, at: PcRef, epoch: u64) -> Result<PcLook, PcError> {
        let (node, control) = self.fresh(app, at, epoch)?;
        let place = self.place(app, &node)?;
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
        let (node, now) = self.fresh(app, at, epoch)?;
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
        // Once the request is on the bus, no answer means nobody knows whether it ran.
        let sent = |result: Result<bool, PcError>| match result {
            Ok(true) => Ok(()),
            Ok(false) => Err(PcError::Failed("the app said no".to_owned())),
            Err(PcError::NotPossible) => Err(PcError::NotPossible),
            Err(_) => Err(PcError::MayHaveRun),
        };
        let do_action = |wanted: fn(&[String]) -> Option<usize>| {
            let index = wanted(&self.tree.action_names(&node)?).ok_or(PcError::NotPossible)?;
            let index = i32::try_from(index).map_err(|_| PcError::NotPossible)?;
            last_check()?;
            sent(self.tree.call(&node, ACTION, "DoAction", &(index,)))
        };
        match step {
            PcStep::Press { .. } | PcStep::Toggle { .. } => do_action(press_action),
            PcStep::Expand { open, .. } => {
                if now.on == Some(*open) {
                    return Ok(());
                }
                do_action(open_action)
            }
            PcStep::Select { .. } => {
                let parent = self.tree.parent(&node)?.ok_or(PcError::NotPossible)?;
                // The parent is the app's own word for it: only its own process is asked.
                if self.tree.pid(&parent.bus) != Some(app.pid) || !self.tree.selects(&parent) {
                    return Err(PcError::NotPossible);
                }
                let index: i32 = self.tree.call(&node, ACCESSIBLE, "GetIndexInParent", &())?;
                last_check()?;
                sent(self.tree.call(&parent, SELECTION, "SelectChild", &(index,)))
            }
            PcStep::SetText { text, .. } => {
                last_check()?;
                sent(
                    self.tree
                        .call(&node, EDITABLE, "SetTextContents", &(text.as_str(),)),
                )
            }
        }
    }

    fn person_is_in(&self, app: &PcAppId) -> Result<bool, PcError> {
        let active = self.shown(app.pid)?.windows.iter().any(|window| {
            self.tree
                .states(window)
                .map_or(true, |states| states.contains(State::Active))
        });
        Ok(active && idle_ms(&self.tree.session).is_none_or(|idle| idle < PERSON_MS))
    }
}

/// How long no key or pointer has moved; `None` where the desktop does not say.
fn idle_ms(session: &Connection) -> Option<u64> {
    let mutter = session
        .call_method(
            Some("org.gnome.Mutter.IdleMonitor"),
            "/org/gnome/Mutter/IdleMonitor/Core",
            Some("org.gnome.Mutter.IdleMonitor"),
            "GetIdletime",
            &(),
        )
        .and_then(|reply| reply.body().deserialize::<u64>())
        .ok();
    // Under Wayland the X server sees only its own windows, so its answer would be wrong.
    mutter.or_else(|| {
        std::env::var_os("WAYLAND_DISPLAY")
            .is_none()
            .then(x_idle_ms)
            .flatten()
    })
}

fn x_idle_ms() -> Option<u64> {
    use x11rb::connection::Connection as _;
    use x11rb::protocol::screensaver::ConnectionExt as _;

    let (display, screen) = x11rb::connect(None).ok()?;
    let root = display.setup().roots.get(screen)?.root;
    let info = display.screensaver_query_info(root).ok()?.reply().ok()?;
    Some(u64::from(info.ms_since_user_input))
}

/// The language of this session's programs, as `ll-CC`.
fn language_of(variables: impl Fn(&str) -> Option<String>) -> String {
    let value = ["LANGUAGE", "LC_ALL", "LC_MESSAGES", "LANG"]
        .iter()
        .find_map(|name| variables(name).filter(|value| !value.is_empty()))
        .unwrap_or_default();
    let tag = value
        .split([':', '.', '@'])
        .next()
        .unwrap_or_default()
        .replace('_', "-");
    if matches!(tag.as_str(), "" | "C" | "POSIX") {
        "en-US".to_owned()
    } else {
        tag
    }
}

pub(crate) struct LinuxPc {
    reader: Worker<Reader>,
    epoch: Arc<AtomicU64>,
}

impl std::fmt::Debug for LinuxPc {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("LinuxPc")
    }
}

impl LinuxPc {
    pub(crate) fn new() -> Self {
        LinuxPc {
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

impl PcDriver for LinuxPc {
    fn apps(&self) -> Result<Vec<PcApp>, PcError> {
        self.reader.call(READ_LIMIT, |reader, _| reader.apps())
    }

    fn app(&self, app: &PcAppId) -> Result<PcApp, PcError> {
        let app = app.clone();
        self.reader
            .call(STEP_LIMIT, move |reader, _| reader.app(&app))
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
        let app = app.clone();
        self.reader
            .call(STEP_LIMIT, move |reader, _| reader.person_is_in(&app))
    }

    fn language(&self) -> Option<String> {
        Some(language_of(|name| std::env::var(name).ok()))
    }

    fn drop_refs(&self) {
        self.epoch.fetch_add(1, Ordering::SeqCst);
    }

    fn rest(&self) {
        self.drop_refs();
        self.reader.rest();
    }
}
