use std::path::{Path, PathBuf};

use crate::PathsError;

pub const RUN_VALUE_NAME: &str = "Forge";
pub const BACKGROUND_FLAG: &str = "--background";
pub const LAUNCH_AGENT_LABEL: &str = "app.forge.desktop";

pub trait Autostart: std::fmt::Debug + Send + Sync {
    fn is_enabled(&self) -> Result<bool, PathsError>;
    fn set(&self, enabled: bool) -> Result<(), PathsError>;
}

pub fn run_command_line(exe: &Path) -> String {
    format!("\"{}\" {BACKGROUND_FLAG}", exe.display())
}

pub fn launch_agent_plist(exe: &Path) -> String {
    format!(
        concat!(
            "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n",
            "<!DOCTYPE plist PUBLIC \"-//Apple//DTD PLIST 1.0//EN\" ",
            "\"http://www.apple.com/DTDs/PropertyList-1.0.dtd\">\n",
            "<plist version=\"1.0\">\n<dict>\n",
            "  <key>Label</key>\n  <string>{label}</string>\n",
            "  <key>ProgramArguments</key>\n  <array>\n",
            "    <string>{exe}</string>\n    <string>{flag}</string>\n  </array>\n",
            "  <key>RunAtLoad</key>\n  <true/>\n",
            "</dict>\n</plist>\n"
        ),
        label = LAUNCH_AGENT_LABEL,
        exe = xml_escape(&exe.display().to_string()),
        flag = BACKGROUND_FLAG,
    )
}

/// The XDG autostart entry. A desktop `Exec` line quotes its program and doubles `%`; the file
/// format then reads a backslash as an escape, so each one is written twice.
pub fn autostart_entry(exe: &Path) -> String {
    let mut program = String::new();
    for c in exe.display().to_string().chars() {
        if matches!(c, '"' | '`' | '$' | '\\') {
            program.push('\\');
        }
        program.push(c);
        if c == '%' {
            program.push('%');
        }
    }
    format!(
        "[Desktop Entry]\nType=Application\nName=Forge\nExec=\"{}\" {BACKGROUND_FLAG}\nTerminal=false\n",
        program.replace('\\', "\\\\")
    )
}

#[derive(Debug, Clone)]
pub struct DesktopEntryFile {
    dir: PathBuf,
    exe: PathBuf,
}

impl DesktopEntryFile {
    pub fn new(dir: PathBuf, exe: PathBuf) -> Self {
        Self { dir, exe }
    }

    pub fn path(&self) -> PathBuf {
        self.dir.join("forge.desktop")
    }
}

impl Autostart for DesktopEntryFile {
    fn is_enabled(&self) -> Result<bool, PathsError> {
        Ok(self.path().is_file())
    }

    fn set(&self, enabled: bool) -> Result<(), PathsError> {
        set_file(&self.dir, self.path(), enabled, || {
            autostart_entry(&self.exe)
        })
    }
}

fn set_file(
    dir: &Path,
    file: PathBuf,
    enabled: bool,
    text: impl FnOnce() -> String,
) -> Result<(), PathsError> {
    if enabled {
        std::fs::create_dir_all(dir).map_err(|source| PathsError::Create {
            path: dir.to_path_buf(),
            source,
        })?;
        std::fs::write(&file, text()).map_err(|source| PathsError::Io { path: file, source })
    } else {
        match std::fs::remove_file(&file) {
            Ok(()) => Ok(()),
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => Ok(()),
            Err(source) => Err(PathsError::Io { path: file, source }),
        }
    }
}

fn xml_escape(text: &str) -> String {
    text.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
}

#[derive(Debug, Clone)]
pub struct LaunchAgentFile {
    dir: PathBuf,
    exe: PathBuf,
}

impl LaunchAgentFile {
    pub fn new(dir: PathBuf, exe: PathBuf) -> Self {
        Self { dir, exe }
    }

    pub fn path(&self) -> PathBuf {
        self.dir.join(format!("{LAUNCH_AGENT_LABEL}.plist"))
    }
}

impl Autostart for LaunchAgentFile {
    fn is_enabled(&self) -> Result<bool, PathsError> {
        Ok(self.path().is_file())
    }

    fn set(&self, enabled: bool) -> Result<(), PathsError> {
        set_file(&self.dir, self.path(), enabled, || {
            launch_agent_plist(&self.exe)
        })
    }
}

#[derive(Debug, Clone)]
pub struct OsAutostart {
    exe: PathBuf,
}

impl OsAutostart {
    pub fn new(exe: PathBuf) -> Self {
        Self { exe }
    }

    pub fn for_current_exe() -> Result<Self, PathsError> {
        let exe = std::env::current_exe().map_err(|source| PathsError::Io {
            path: PathBuf::from("<current exe>"),
            source,
        })?;
        Ok(Self::new(exe))
    }

    #[cfg(target_os = "macos")]
    fn launch_agents(&self) -> Result<LaunchAgentFile, PathsError> {
        let home = crate::os::home_dir().ok_or(PathsError::InvalidInput("home folder"))?;
        Ok(LaunchAgentFile::new(
            home.join("Library").join("LaunchAgents"),
            self.exe.clone(),
        ))
    }
}

#[cfg(windows)]
impl Autostart for OsAutostart {
    fn is_enabled(&self) -> Result<bool, PathsError> {
        Ok(crate::os::run_entry(RUN_VALUE_NAME).is_some())
    }

    fn set(&self, enabled: bool) -> Result<(), PathsError> {
        let result = if enabled {
            crate::os::set_run_entry(RUN_VALUE_NAME, &run_command_line(&self.exe))
        } else {
            crate::os::remove_run_entry(RUN_VALUE_NAME)
        };
        result.map_err(|source| PathsError::Io {
            path: PathBuf::from("HKCU\\Software\\Microsoft\\Windows\\CurrentVersion\\Run"),
            source,
        })
    }
}

#[cfg(all(not(windows), target_os = "macos"))]
impl Autostart for OsAutostart {
    fn is_enabled(&self) -> Result<bool, PathsError> {
        self.launch_agents()?.is_enabled()
    }

    fn set(&self, enabled: bool) -> Result<(), PathsError> {
        self.launch_agents()?.set(enabled)
    }
}

#[cfg(all(not(windows), not(target_os = "macos")))]
impl OsAutostart {
    fn desktop_entry(&self) -> Result<DesktopEntryFile, PathsError> {
        let config = crate::xdg::config_home().ok_or(PathsError::InvalidInput("home folder"))?;
        Ok(DesktopEntryFile::new(
            config.join("autostart"),
            self.exe.clone(),
        ))
    }
}

#[cfg(all(not(windows), not(target_os = "macos")))]
impl Autostart for OsAutostart {
    fn is_enabled(&self) -> Result<bool, PathsError> {
        self.desktop_entry()?.is_enabled()
    }

    fn set(&self, enabled: bool) -> Result<(), PathsError> {
        self.desktop_entry()?.set(enabled)
    }
}
