use std::ffi::OsStr;
use std::path::{Path, PathBuf};

use forge_core::ipc_evidence::{Ready, ReadyRow, ReadyTool};
use forge_core::settings;
use forge_paths::install_map::InstallMap;

use crate::rea::{NODE_INSTALL_NAME, REA_INSTALL_NAME, entry_script, rea_pin};

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Located {
    pub node: Option<PathBuf>,
    pub ghidra: Option<PathBuf>,
    pub jdk: Option<PathBuf>,
    pub apktool: Option<PathBuf>,
    pub jadx: Option<PathBuf>,
    pub adb: Option<PathBuf>,
}

pub trait Probe: Send + Sync {
    fn which(&self, exe: &str) -> Option<PathBuf>;
    fn node_version(&self, node: &Path) -> Option<String>;
    fn which_program(&self, exe: &str) -> Option<PathBuf> {
        self.which(exe)
    }
}

pub const NODE_MAJOR_MIN: u32 = 22;

fn exe_names(exe: &str) -> Vec<String> {
    if cfg!(windows) && Path::new(exe).extension().is_none() {
        let pathext = std::env::var("PATHEXT").unwrap_or_else(|_| ".COM;.EXE;.BAT;.CMD".into());
        pathext
            .split(';')
            .filter(|ext| !ext.is_empty())
            .map(|ext| format!("{exe}{}", ext.to_ascii_lowercase()))
            .collect()
    } else {
        vec![exe.to_owned()]
    }
}

pub fn which_in(path_var: &OsStr, exe: &str) -> Option<PathBuf> {
    let names = exe_names(exe);
    std::env::split_paths(path_var)
        .filter(|dir| dir.is_absolute())
        .find_map(|dir| {
            names
                .iter()
                .map(|name| dir.join(name))
                .find(|candidate| candidate.is_file())
        })
}

#[cfg(windows)]
pub fn is_program(path: &Path) -> bool {
    path.extension()
        .is_some_and(|ext| ext.eq_ignore_ascii_case("exe"))
        && path.is_file()
}

#[cfg(unix)]
pub fn is_program(path: &Path) -> bool {
    use std::io::Read;
    use std::os::unix::fs::PermissionsExt;
    let Ok(meta) = std::fs::metadata(path) else {
        return false;
    };
    if !meta.is_file() || meta.permissions().mode() & 0o111 == 0 {
        return false;
    }
    let mut head = [0_u8; 2];
    let read = std::fs::File::open(path).and_then(|mut file| file.read(&mut head));
    matches!(read, Ok(2)) && head != *b"#!"
}

pub fn program_in(path_var: &OsStr, exe: &str) -> Option<PathBuf> {
    let name = if cfg!(windows) {
        format!("{exe}.exe")
    } else {
        exe.to_owned()
    };
    std::env::split_paths(path_var)
        .filter(|dir| dir.is_absolute())
        .map(|dir| dir.join(&name))
        .find(|candidate| is_program(candidate))
}

pub fn node_binary(install_dir: &Path) -> Option<PathBuf> {
    let mut roots = vec![install_dir.to_path_buf()];
    if let Ok(entries) = std::fs::read_dir(install_dir) {
        let mut dirs: Vec<PathBuf> = entries
            .filter_map(Result::ok)
            .filter(|entry| entry.file_type().is_ok_and(|kind| kind.is_dir()))
            .map(|entry| entry.path())
            .collect();
        dirs.sort();
        roots.extend(dirs);
    }
    roots.into_iter().find_map(|root| {
        [root.join("node.exe"), root.join("bin").join("node")]
            .into_iter()
            .find(|candidate| candidate.is_file())
    })
}

pub fn node_major(version: &str) -> Option<u32> {
    version
        .trim()
        .trim_start_matches('v')
        .split('.')
        .next()?
        .parse()
        .ok()
}

fn newest<'a>(map: &'a InstallMap, name: &str) -> Vec<&'a forge_paths::install_map::InstallRecord> {
    let mut rows: Vec<_> = map
        .list()
        .iter()
        .filter(|row| row.name == name && row.path.is_dir())
        .collect();
    rows.sort_by_key(|row| std::cmp::Reverse(row.installed_at_ms));
    rows
}

pub fn rea_install(map: &InstallMap) -> Option<(PathBuf, String)> {
    newest(map, REA_INSTALL_NAME).into_iter().find_map(|row| {
        entry_script(&row.path)?;
        Some((row.path.clone(), row.version.clone().unwrap_or_default()))
    })
}

fn row(tool: ReadyTool, state: Ready, note: impl Into<String>, path: Option<PathBuf>) -> ReadyRow {
    ReadyRow {
        tool,
        state,
        note: note.into(),
        path,
    }
}

fn rea_row(map: &InstallMap) -> ReadyRow {
    match rea_install(map) {
        Some((path, version)) => row(
            ReadyTool::Rea,
            Ready::Found,
            format!("REA {version} (installed by Forge)"),
            Some(path),
        ),
        None if rea_pin().is_none() => row(
            ReadyTool::Rea,
            Ready::Missing,
            "not installed; this REA version has no reviewed checksum yet, so Forge cannot install it",
            None,
        ),
        None => row(
            ReadyTool::Rea,
            Ready::Missing,
            "not installed; a person installs it in Evidence › REA › Install",
            None,
        ),
    }
}

pub fn node_path(map: &InstallMap, located: &Located, probe: &dyn Probe) -> Option<PathBuf> {
    located
        .node
        .clone()
        .or_else(|| {
            newest(map, NODE_INSTALL_NAME)
                .into_iter()
                .find_map(|row| node_binary(&row.path))
        })
        .or_else(|| probe.which_program("node"))
}

fn node_row(map: &InstallMap, located: &Located, probe: &dyn Probe) -> ReadyRow {
    let missing = format!(
        "not found; set {} in Settings › Tools to an existing node, or a person installs it in Evidence › REA",
        settings::EVIDENCE_TOOL_NODE
    );
    let Some(node) = node_path(map, located, probe) else {
        return row(ReadyTool::Node, Ready::Missing, missing, None);
    };
    match probe.node_version(&node) {
        Some(version) if node_major(&version).is_some_and(|major| major >= NODE_MAJOR_MIN) => row(
            ReadyTool::Node,
            Ready::Found,
            format!("Node {}", version.trim()),
            Some(node),
        ),
        Some(version) => row(
            ReadyTool::Node,
            Ready::Missing,
            format!(
                "Node {} is too old; REA needs {NODE_MAJOR_MIN} or newer",
                version.trim()
            ),
            Some(node),
        ),
        None => row(
            ReadyTool::Node,
            Ready::Missing,
            "node did not answer --version",
            Some(node),
        ),
    }
}

fn located_or_path(
    tool: ReadyTool,
    located: Option<&PathBuf>,
    exe: &str,
    key: &str,
    probe: &dyn Probe,
    when_missing: Ready,
    missing_note: &str,
) -> ReadyRow {
    if let Some(path) = located {
        return if path.exists() {
            row(
                tool,
                Ready::Found,
                format!("set in {key}"),
                Some(path.clone()),
            )
        } else {
            row(
                tool,
                Ready::Missing,
                format!("{key} points at a path that does not exist"),
                Some(path.clone()),
            )
        };
    }
    match probe.which(exe) {
        Some(path) => row(tool, Ready::Found, "found on PATH", Some(path)),
        None => row(tool, when_missing, missing_note, None),
    }
}

pub fn check(map: &InstallMap, located: &Located, probe: &dyn Probe) -> Vec<ReadyRow> {
    let hint = |key: &str| format!("not found; set {key} in Settings › Tools");
    let ghidra = match &located.ghidra {
        Some(path) if path.is_dir() => row(
            ReadyTool::Ghidra,
            Ready::Found,
            format!("set in {}", settings::EVIDENCE_TOOL_GHIDRA),
            Some(path.clone()),
        ),
        Some(path) => row(
            ReadyTool::Ghidra,
            Ready::Missing,
            format!(
                "{} points at a folder that does not exist",
                settings::EVIDENCE_TOOL_GHIDRA
            ),
            Some(path.clone()),
        ),
        None => row(
            ReadyTool::Ghidra,
            Ready::Missing,
            format!(
                "not found; set {} in Settings › Tools to the Ghidra folder",
                settings::EVIDENCE_TOOL_GHIDRA
            ),
            None,
        ),
    };
    vec![
        rea_row(map),
        node_row(map, located, probe),
        ghidra,
        located_or_path(
            ReadyTool::Jdk,
            located.jdk.as_ref(),
            "java",
            settings::EVIDENCE_TOOL_JDK,
            probe,
            Ready::Missing,
            &hint(settings::EVIDENCE_TOOL_JDK),
        ),
        located_or_path(
            ReadyTool::Apktool,
            located.apktool.as_ref(),
            "apktool",
            settings::EVIDENCE_TOOL_APKTOOL,
            probe,
            Ready::Missing,
            &hint(settings::EVIDENCE_TOOL_APKTOOL),
        ),
        located_or_path(
            ReadyTool::Jadx,
            located.jadx.as_ref(),
            "jadx",
            settings::EVIDENCE_TOOL_JADX,
            probe,
            Ready::Missing,
            &hint(settings::EVIDENCE_TOOL_JADX),
        ),
        located_or_path(
            ReadyTool::Adb,
            located.adb.as_ref(),
            "adb",
            settings::EVIDENCE_TOOL_ADB,
            probe,
            Ready::Optional,
            "only for a device",
        ),
    ]
}

pub fn missing_for_rea(rows: &[ReadyRow]) -> Vec<ReadyTool> {
    rows.iter()
        .filter(|row| matches!(row.tool, ReadyTool::Rea | ReadyTool::Node))
        .filter(|row| row.state != Ready::Found)
        .map(|row| row.tool)
        .collect()
}

pub fn line(rows: &[ReadyRow]) -> String {
    rows.iter()
        .map(|row| {
            let mark = match row.state {
                Ready::Found => "✓",
                Ready::Missing => "✗",
                Ready::Optional => "–",
            };
            format!("{} {mark} {}", row.tool, row.note)
        })
        .collect::<Vec<_>>()
        .join(" · ")
}
