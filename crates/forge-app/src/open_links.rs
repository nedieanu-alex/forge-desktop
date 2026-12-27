use std::path::{Path, PathBuf};

const URL_BYTES: usize = 8_000;

#[derive(Debug, PartialEq, Eq)]
enum Target {
    Page(String),
    Folder(PathBuf),
}

/// Open the web pages and folders this frame asked for. eframe is built without its own
/// `links` feature, and chat text can hold any address, so only web pages and folders on
/// this computer pass.
pub fn open_requested(ctx: &egui::Context) {
    let mut wanted = Vec::new();
    ctx.output_mut(|output| {
        output.commands.retain(|command| match command {
            egui::OutputCommand::OpenUrl(open) => {
                wanted.push(open.url.clone());
                false
            }
            _ => true,
        });
    });
    for url in wanted {
        let opened = match target(&url) {
            Some(Target::Page(page)) => forge_paths::os::open_web_page(&page),
            Some(Target::Folder(folder)) => forge_paths::os::open_in_file_manager(&folder),
            None => {
                tracing::warn!(target: "forge::links", "an address that is no web page or local folder was not opened");
                continue;
            }
        };
        match opened {
            Ok(()) => tracing::info!(target: "forge::links", "opened outside Forge"),
            Err(error) => tracing::warn!(target: "forge::links", %error, "not opened"),
        }
    }
}

fn target(url: &str) -> Option<Target> {
    if url.len() > URL_BYTES || url.chars().any(|c| c.is_control() || c == '"') {
        return None;
    }
    let lower = url.to_ascii_lowercase();
    if let Some(rest) = lower
        .strip_prefix("https://")
        .or_else(|| lower.strip_prefix("http://"))
    {
        let host = rest.starts_with(|c: char| c.is_alphanumeric() || c == '[');
        return host.then(|| Target::Page(url.to_owned()));
    }
    folder(forge_ui::settings::general::path_of(url)?).map(Target::Folder)
}

/// The folder itself, or the nearest one above it that is there.
fn folder(path: PathBuf) -> Option<PathBuf> {
    if !on_this_computer(&path) {
        return None;
    }
    path.ancestors()
        .find(|path| path.is_dir())
        .map(Path::to_path_buf)
}

fn on_this_computer(path: &Path) -> bool {
    use std::path::{Component, Prefix};
    match path.components().next() {
        Some(Component::Prefix(prefix)) => {
            matches!(prefix.kind(), Prefix::Disk(_)) && path.is_absolute()
        }
        Some(Component::RootDir) => cfg!(unix) && !path.to_string_lossy().starts_with("//"),
        _ => false,
    }
}
