//! The few dialogs Forge asks of `rfd` elsewhere, with the same names, shown by a short
//! `forge web-dialog` process so the window itself never loads GTK.

use std::path::{Path, PathBuf};
use std::process::Stdio;

use forge_paths::os::hide_child_console;

use super::host::DialogRequest;

fn show(request: &DialogRequest) -> Option<String> {
    let asked = serde_json::to_string(request).ok()?;
    let program = std::env::current_exe().ok()?;
    let mut command = std::process::Command::new(program);
    command
        .args(["web-dialog", "--request", &asked])
        .env("GDK_BACKEND", "x11")
        .stdin(Stdio::null())
        .stderr(Stdio::null());
    hide_child_console(&mut command);
    match command.output() {
        Ok(output) if output.status.success() => {
            let text = String::from_utf8_lossy(&output.stdout);
            text.lines()
                .last()
                .filter(|line| !line.is_empty())
                .map(str::to_owned)
        }
        Ok(output) => {
            let text = String::from_utf8_lossy(&output.stdout);
            tracing::warn!(reason = %text.trim(), "the dialog could not be shown");
            None
        }
        Err(error) => {
            tracing::warn!(%error, "the dialog could not be shown");
            None
        }
    }
}

#[derive(Default)]
pub struct FileDialog {
    start: Option<PathBuf>,
    name: String,
    filter: Option<(String, Vec<String>)>,
}

impl FileDialog {
    pub fn new() -> Self {
        Self::default()
    }

    /// GTK cannot make a dialog of this process's window the child of another's; it opens above.
    pub fn set_parent<T>(self, _window: &T) -> Self {
        self
    }

    pub fn set_directory(mut self, start: impl AsRef<Path>) -> Self {
        self.start = Some(start.as_ref().to_path_buf());
        self
    }

    pub fn set_file_name(mut self, name: impl Into<String>) -> Self {
        self.name = name.into();
        self
    }

    pub fn add_filter(mut self, label: impl Into<String>, extensions: &[impl ToString]) -> Self {
        self.filter = Some((
            label.into(),
            extensions.iter().map(ToString::to_string).collect(),
        ));
        self
    }

    pub fn pick_folder(self) -> Option<PathBuf> {
        show(&DialogRequest::Folder { start: self.start }).map(PathBuf::from)
    }

    pub fn pick_file(self) -> Option<PathBuf> {
        show(&DialogRequest::File {
            start: self.start,
            filter: self.filter,
        })
        .map(PathBuf::from)
    }

    pub fn save_file(self) -> Option<PathBuf> {
        show(&DialogRequest::Save {
            start: self.start,
            name: self.name,
            filter: self.filter,
        })
        .map(PathBuf::from)
    }
}

pub enum MessageLevel {
    Warning,
}

pub enum MessageButtons {
    YesNo,
}

#[derive(PartialEq, Eq)]
pub enum MessageDialogResult {
    Yes,
    No,
}

#[derive(Default)]
pub struct MessageDialog {
    title: String,
    text: String,
}

impl MessageDialog {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn set_level(self, _level: MessageLevel) -> Self {
        self
    }

    pub fn set_title(mut self, title: impl Into<String>) -> Self {
        self.title = title.into();
        self
    }

    pub fn set_description(mut self, text: impl Into<String>) -> Self {
        self.text = text.into();
        self
    }

    pub fn set_buttons(self, _buttons: MessageButtons) -> Self {
        self
    }

    pub fn show(self) -> MessageDialogResult {
        match show(&DialogRequest::Confirm {
            title: self.title,
            text: self.text,
        }) {
            Some(_) => MessageDialogResult::Yes,
            None => MessageDialogResult::No,
        }
    }
}
