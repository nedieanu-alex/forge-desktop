use std::io::Read;
use std::path::{Path, PathBuf};

use forge_core::browser::HttpUrl;
use forge_core::ipc_evidence::TargetKind;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Target {
    Url(HttpUrl),
    Path(PathBuf),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Detected {
    pub kind: TargetKind,
    pub why: String,
    pub target: Target,
    pub outside: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum DetectError {
    #[error("the target is empty")]
    Empty,
    #[error("\"{target}\" is not an http(s) URL or an existing path")]
    NotATarget { target: String },
    #[error("\"{target}\" is not a program (.exe, ELF, Mach-O), an .apk, a .wasm file or a folder")]
    Unsupported { target: String },
    #[error("{path}: {reason}")]
    Io { path: String, reason: String },
    #[error("\"{target}\" is outside the project; give a path inside the project folder")]
    Outside { target: String },
    #[error(
        "\"{target}\" is a network share or device path; copy the program into the project folder and give that path"
    )]
    Device { target: String },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Caller {
    Person,
    Agent,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Entry {
    File,
    Dir,
    Other,
}

pub trait Probe {
    fn entry(&self, path: &Path) -> std::io::Result<Entry>;
    fn magic(&self, path: &Path) -> std::io::Result<Vec<u8>>;
    fn canonical(&self, path: &Path) -> std::io::Result<PathBuf>;
    fn is_link(&self, path: &Path) -> bool;
    fn is_file(&self, path: &Path) -> bool {
        matches!(self.entry(path), Ok(Entry::File))
    }
}

pub struct RealFs;

impl Probe for RealFs {
    fn entry(&self, path: &Path) -> std::io::Result<Entry> {
        let meta = std::fs::metadata(path)?;
        Ok(if meta.is_file() {
            Entry::File
        } else if meta.is_dir() {
            Entry::Dir
        } else {
            Entry::Other
        })
    }

    fn magic(&self, path: &Path) -> std::io::Result<Vec<u8>> {
        let file = std::fs::File::open(path)?;
        let mut buf = Vec::with_capacity(MAGIC_BYTES);
        file.take(MAGIC_BYTES as u64).read_to_end(&mut buf)?;
        Ok(buf)
    }

    fn canonical(&self, path: &Path) -> std::io::Result<PathBuf> {
        std::fs::canonicalize(path)
    }

    fn is_link(&self, path: &Path) -> bool {
        std::fs::symlink_metadata(path).is_ok_and(|meta| meta.file_type().is_symlink())
    }
}

fn crosses_link(probe: &impl Probe, path: &Path, root: &Path) -> bool {
    let path = lexical(path);
    let depth = lexical(root).components().count();
    let mut walked = PathBuf::new();
    path.components().enumerate().any(|(at, component)| {
        walked.push(component.as_os_str());
        at >= depth && probe.is_link(&walked)
    })
}

const DEVICE_NAMES: [&str; 4] = ["con", "prn", "aux", "nul"];

fn is_device_name(component: &str) -> bool {
    let stem = component
        .split('.')
        .next()
        .unwrap_or(component)
        .trim_end_matches([' ', ':'])
        .to_ascii_lowercase();
    if DEVICE_NAMES.contains(&stem.as_str()) || stem == "conin$" || stem == "conout$" {
        return true;
    }
    ["com", "lpt"].iter().any(|prefix| {
        stem.strip_prefix(prefix).is_some_and(|rest| {
            rest.chars().count() == 1
                && rest
                    .chars()
                    .all(|c| c.is_ascii_digit() || matches!(c, '¹' | '²' | '³'))
        })
    })
}

fn is_network_or_device(text: &str) -> bool {
    let mut chars = text.chars();
    let lead = matches!(
        (chars.next(), chars.next()),
        (Some('\\' | '/'), Some('\\' | '/'))
    );
    lead || text
        .split(['\\', '/'])
        .any(|component| !component.is_empty() && is_device_name(component))
}

pub fn lexical(path: &Path) -> PathBuf {
    let mut out = PathBuf::new();
    for component in path.components() {
        match component {
            std::path::Component::CurDir => {}
            std::path::Component::ParentDir => {
                let at_root = matches!(
                    out.components().next_back(),
                    None | Some(std::path::Component::RootDir | std::path::Component::Prefix(_))
                );
                if !at_root {
                    out.pop();
                }
            }
            other => out.push(other.as_os_str()),
        }
    }
    out
}

fn same_component(a: &std::ffi::OsStr, b: &std::ffi::OsStr) -> bool {
    if cfg!(windows) {
        a.to_string_lossy()
            .eq_ignore_ascii_case(&b.to_string_lossy())
    } else {
        a == b
    }
}

fn lexically_inside(path: &Path, root: &Path) -> bool {
    let path = lexical(path);
    let root = lexical(root);
    let mut parts = path.components();
    root.components().all(|want| {
        parts
            .next()
            .is_some_and(|got| same_component(got.as_os_str(), want.as_os_str()))
    })
}

const SHOWN_CHARS: usize = 80;
const MAGIC_BYTES: usize = 8;
const FAT_ARCHES_MAX: u32 = 30;

fn shown(text: &str) -> String {
    let mut out: String = text.chars().take(SHOWN_CHARS).collect();
    if text.chars().count() > SHOWN_CHARS {
        out.push('…');
    }
    out
}

fn not_a_target(text: &str) -> DetectError {
    DetectError::NotATarget {
        target: shown(text),
    }
}

fn is_http(text: &str) -> bool {
    let lower = text.get(..8).unwrap_or(text).to_ascii_lowercase();
    lower.starts_with("http://") || lower.starts_with("https://")
}

fn has_scheme(text: &str) -> bool {
    text.split_once("://").is_some_and(|(scheme, _)| {
        scheme.len() >= 2
            && scheme
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'+' | b'-' | b'.'))
    })
}

fn is_outside(probe: &impl Probe, path: &Path, project_root: &Path) -> bool {
    match (probe.canonical(path), probe.canonical(project_root)) {
        (Ok(path), Ok(root)) => !path.starts_with(root),
        _ => true,
    }
}

fn extension(path: &Path) -> String {
    path.extension()
        .map(|ext| ext.to_string_lossy().to_ascii_lowercase())
        .unwrap_or_default()
}

fn read_magic(probe: &impl Probe, path: &Path) -> Result<Vec<u8>, DetectError> {
    probe.magic(path).map_err(|err| DetectError::Io {
        path: shown(&path.display().to_string()),
        reason: err.to_string(),
    })
}

fn folder_kind(probe: &impl Probe, path: &Path) -> (TargetKind, String) {
    let resources = path.join("resources");
    if probe.is_file(&resources.join("app.asar"))
        || probe.is_file(&resources.join("app").join("package.json"))
    {
        return (TargetKind::Electron, "resources/app.asar".to_owned());
    }
    (TargetKind::Folder, "the folder".to_owned())
}

fn file_kind(
    probe: &impl Probe,
    path: &Path,
    text: &str,
) -> Result<(TargetKind, String), DetectError> {
    match extension(path).as_str() {
        "apk" => return Ok((TargetKind::Android, "the .apk extension".to_owned())),
        "wasm" => return Ok((TargetKind::Wasm, "the .wasm extension".to_owned())),
        "asar" => return Ok((TargetKind::Electron, "the .asar extension".to_owned())),
        _ => {}
    }
    let magic = read_magic(probe, path)?;
    if magic.starts_with(b"MZ") {
        let beside = path
            .parent()
            .is_some_and(|dir| probe.is_file(&dir.join("resources").join("app.asar")));
        return Ok(if beside {
            (
                TargetKind::Electron,
                "resources/app.asar next to the program".to_owned(),
            )
        } else {
            (TargetKind::Binary, "the PE header".to_owned())
        });
    }
    if magic.starts_with(b"\x7fELF") {
        return Ok((TargetKind::Binary, "the ELF header".to_owned()));
    }
    if is_mach_o(&magic) {
        return Ok((TargetKind::Binary, "the Mach-O header".to_owned()));
    }
    if magic.starts_with(b"\0asm") {
        return Ok((TargetKind::Wasm, "the WebAssembly header".to_owned()));
    }
    Err(DetectError::Unsupported {
        target: shown(text),
    })
}

fn is_mach_o(magic: &[u8]) -> bool {
    const THIN: [[u8; 4]; 4] = [
        [0xFE, 0xED, 0xFA, 0xCE],
        [0xFE, 0xED, 0xFA, 0xCF],
        [0xCE, 0xFA, 0xED, 0xFE],
        [0xCF, 0xFA, 0xED, 0xFE],
    ];
    let Some(head) = magic.get(..4) else {
        return false;
    };
    if THIN.iter().any(|thin| thin == head) {
        return true;
    }
    head == [0xCA, 0xFE, 0xBA, 0xBE]
        && magic
            .get(4..8)
            .and_then(|count| <[u8; 4]>::try_from(count).ok())
            .is_some_and(|count| (1..=FAT_ARCHES_MAX).contains(&u32::from_be_bytes(count)))
}

pub fn detect(target: &str, project_root: &Path) -> Result<Detected, DetectError> {
    detect_with(&RealFs, target, project_root, Caller::Person)
}

pub fn detect_with(
    probe: &impl Probe,
    target: &str,
    project_root: &Path,
    caller: Caller,
) -> Result<Detected, DetectError> {
    let text = target.trim();
    if text.is_empty() {
        return Err(DetectError::Empty);
    }
    if is_http(text) {
        let url = HttpUrl::new(text).map_err(|_| not_a_target(text))?;
        return Ok(Detected {
            kind: TargetKind::Web,
            why: "detected from URL".to_owned(),
            target: Target::Url(url),
            outside: false,
        });
    }
    if has_scheme(text) {
        return Err(not_a_target(text));
    }
    if is_network_or_device(text) {
        return Err(DetectError::Device {
            target: shown(text),
        });
    }
    let given = Path::new(text);
    let path = if given.is_absolute() {
        given.to_path_buf()
    } else {
        project_root.join(given)
    };
    let refuse_outside = || DetectError::Outside {
        target: shown(text),
    };
    if caller == Caller::Agent
        && (!lexically_inside(&path, project_root) || crosses_link(probe, &path, project_root))
    {
        return Err(refuse_outside());
    }
    let entry = match probe.entry(&path) {
        Ok(entry) => entry,
        Err(err) if err.kind() == std::io::ErrorKind::PermissionDenied => {
            return Err(DetectError::Io {
                path: shown(text),
                reason: err.to_string(),
            });
        }
        Err(_) => return Err(not_a_target(text)),
    };
    let outside = is_outside(probe, &path, project_root);
    if caller == Caller::Agent && outside {
        return Err(refuse_outside());
    }
    let (kind, what) = match entry {
        Entry::Dir => folder_kind(probe, &path),
        Entry::File => file_kind(probe, &path, text)?,
        Entry::Other => {
            return Err(DetectError::Unsupported {
                target: shown(text),
            });
        }
    };
    Ok(Detected {
        kind,
        why: format!("detected from {what}"),
        outside,
        target: Target::Path(path),
    })
}
