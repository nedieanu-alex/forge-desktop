//! Finding the Forge data folder for the window: `--data-dir`, else the pointer file, else the
//! per-user application-data default. There is no first-run folder picker.
//!
//! The only remaining question is the explicit system-drive confirmation for an existing pointer.
//! It goes through [`Chooser`], so tests answer it without any dialog. The real chooser
//! ([`NativeChooser`]) is only built in a real GUI run.

use std::path::Path;

#[cfg(target_os = "linux")]
use crate::linux::dialog as rfd;
use anyhow::Context as _;
use forge_paths::DataDir;
use forge_paths::resolve::{self, exe_dir};

pub trait Chooser {
    fn confirm_system_drive(&self, folder: &Path) -> bool;
}

/// Resolve the folder, asking through `chooser` only when an existing pointer points at an
/// unconfirmed folder on the system drive. A declined pointer is forgotten and resolution falls
/// back to `default_dir`; nothing is ever written for the default.
pub fn resolve_with(
    flag: Option<&Path>,
    exe: &Path,
    default_dir: &Path,
    chooser: &dyn Chooser,
) -> anyhow::Result<DataDir> {
    loop {
        let found = resolve::resolve_or_default(flag, exe, default_dir)
            .context("cannot resolve the data folder")?;
        if !found.needs_c_confirmation {
            return Ok(found.dir);
        }
        if chooser.confirm_system_drive(found.dir.root()) {
            resolve::confirm_c_folder(exe, &found.dir).context("cannot save the confirmation")?;
            return Ok(found.dir);
        }
        resolve::clear_pointer(exe).context("cannot forget the declined folder")?;
    }
}

/// Resolve for a real GUI run. There is no cancel answer: the default always exists.
pub fn resolve_for_ui(flag: Option<&Path>) -> anyhow::Result<DataDir> {
    let exe = exe_dir().context("cannot find the folder of forge.exe")?;
    let default = resolve::default_data_dir().context("cannot find the default data folder")?;
    resolve_with(flag, &exe, &default, &NativeChooser)
}

/// The OS message box (`rfd`). Platforms without one decline a C: pointer, which then falls back
/// to the per-user default.
struct NativeChooser;

impl Chooser for NativeChooser {
    #[cfg(any(windows, target_os = "macos", target_os = "linux"))]
    fn confirm_system_drive(&self, folder: &Path) -> bool {
        let answer = rfd::MessageDialog::new()
            .set_level(rfd::MessageLevel::Warning)
            .set_title("Forge")
            .set_description(format!(
                "This is on C:, are you sure?\n\n{}",
                folder.display()
            ))
            .set_buttons(rfd::MessageButtons::YesNo)
            .show();
        answer == rfd::MessageDialogResult::Yes
    }

    #[cfg(not(any(windows, target_os = "macos", target_os = "linux")))]
    fn confirm_system_drive(&self, _folder: &Path) -> bool {
        false
    }
}
