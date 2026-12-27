use std::path::PathBuf;

use clap::{Parser, Subcommand};

/// Frames rendered before a `--screenshot` is taken, unless `--exit-after-frames` says otherwise.
pub const DEFAULT_SCREENSHOT_FRAMES: u32 = 30;

/// Forge: run AI coding agents as a team, locally.
#[derive(Debug, Parser)]
#[command(name = "forge", version, about)]
pub struct Cli {
    /// Forge data folder. Without it the saved choice is used, or you are asked in the app.
    #[arg(long, value_name = "PATH", global = true)]
    pub data_dir: Option<PathBuf>,

    #[arg(
        long,
        value_name = "FILE",
        global = true,
        help = "With doctor: write the report to this file"
    )]
    pub out: Option<PathBuf>,

    /// Save a PNG of the first frames to this file, then exit.
    #[arg(long, value_name = "PNG")]
    pub screenshot: Option<PathBuf>,

    /// Save a PNG of every gallery scene into this folder, then exit (developer tool).
    #[arg(long, value_name = "DIR", hide = true, conflicts_with = "screenshot")]
    pub gallery: Option<PathBuf>,

    #[arg(long, value_name = "SCALE", hide = true, requires = "gallery")]
    pub gallery_scale: Option<f32>,

    #[arg(long, value_name = "TEXT", hide = true, requires = "gallery")]
    pub gallery_only: Option<String>,

    #[arg(
        long,
        help = "Open minimized to the taskbar or dock (what \"Start Forge when I sign in\" runs)"
    )]
    pub background: bool,

    /// Frames to render before the screenshot is taken (default 30 with `--screenshot`).
    #[arg(long, value_name = "N", requires = "screenshot")]
    pub exit_after_frames: Option<u32>,

    /// Log level: error, warn, info, debug or trace.
    #[arg(long, value_name = "LEVEL", default_value = "info", value_parser = parse_log_level, global = true)]
    pub log_level: String,

    /// Without a subcommand the window opens.
    #[command(subcommand)]
    pub command: Option<Command>,
}

/// Headless subcommands. None of them opens a window or asks a question.
#[derive(Debug, Subcommand)]
pub enum Command {
    /// Run the background daemon for the data folder (or stop it with `--stop`).
    Daemon {
        /// Ask the running daemon to exit now.
        #[arg(long)]
        stop: bool,
    },
    /// Check the data folder, the daemon connection and the database.
    Doctor {
        /// Print the report as JSON.
        #[arg(long)]
        json: bool,
    },
    /// Connect to the daemon and print one JSON line (diagnostic).
    #[cfg(target_os = "linux")]
    #[command(
        hide = true,
        about = "Draw the web panes. The window starts this hidden command."
    )]
    WebHost,
    #[cfg(target_os = "linux")]
    #[command(
        hide = true,
        about = "Show one dialog. The window starts this hidden command."
    )]
    WebDialog {
        #[arg(long, value_name = "JSON", help = "What to ask for.")]
        request: String,
    },
    #[command(hide = true)]
    Ping {
        /// Start the daemon if it is not running.
        #[arg(long)]
        spawn: bool,
        /// Publish one `ping` event with this text.
        #[arg(long, value_name = "TEXT")]
        publish: Option<String>,
    },
    /// Inspect or manage the local code index.
    Index {
        /// Index operation.
        #[command(subcommand)]
        command: IndexCommand,
    },
    /// Serve the per-turn Hydra MCP endpoint on stdio. Engines start this hidden command.
    #[command(hide = true)]
    McpServe {
        /// Turn-scoped lead capability, as 32 hexadecimal characters.
        #[arg(long, value_name = "HEX")]
        cap: String,
        /// Comma-separated tool groups minted for this turn (internal).
        #[arg(long, value_name = "GROUPS")]
        tool_groups: String,
        /// Maximum seconds one subagent_wait call may wait.
        #[arg(long, value_name = "N", default_value_t = forge_mcp::DEFAULT_MAX_WAIT_S)]
        max_wait_s: u32,
    },
    #[command(
        hide = true,
        about = "Relay one of your MCP servers to an engine on stdio. Engines start this hidden command."
    )]
    McpProxy {
        #[arg(
            long,
            value_name = "HEX",
            help = "Turn-scoped capability, as 32 hexadecimal characters."
        )]
        cap: String,
        #[arg(long, value_name = "NAME", help = "The MCP server to start.")]
        server: String,
    },
    #[command(
        hide = true,
        about = "Move the data folder after the window closes. The window starts this hidden command."
    )]
    MoveData {
        #[arg(long, value_name = "DIR", help = "The current data folder.")]
        from: PathBuf,
        #[arg(long, value_name = "DIR", help = "The empty folder to move to.")]
        to: PathBuf,
        #[arg(long, value_name = "PID", help = "The window process to wait for.")]
        after: u32,
    },
}

/// Code-index subcommands.
#[derive(Debug, Subcommand)]
pub enum IndexCommand {
    /// Print daemon-wide index status as JSON.
    Status {
        #[arg(
            long,
            help = "Open this project folder first and wait for its index",
            value_name = "DIR"
        )]
        root: Option<PathBuf>,
    },
    /// Install the pinned CodeGraph backend into a user-chosen folder.
    Install {
        /// Chosen install parent folder. There is no default because the user chooses locations.
        #[arg(long, value_name = "DIR", required = true)]
        dest: PathBuf,
        /// Confirm that a destination on the system drive was intentional.
        #[arg(long)]
        confirm_system_drive: bool,
    },
    /// Synchronize one project's index.
    Sync {
        /// Forge project id.
        #[arg(long, value_name = "ID", required_unless_present = "root")]
        project: Option<i64>,
        #[arg(
            long,
            help = "Open this project folder first instead of naming an id",
            value_name = "DIR",
            conflicts_with = "project"
        )]
        root: Option<PathBuf>,
    },
    /// Ask one natural-language question of the project index.
    Explore {
        /// Query text.
        query: String,
        #[arg(
            long,
            help = "Open this project folder first and wait for its index",
            value_name = "DIR"
        )]
        root: Option<PathBuf>,
    },
}

pub fn doctor_out() -> Option<PathBuf> {
    Cli::try_parse_from(std::env::args_os()).ok()?.out
}

impl Cli {
    /// Frames to render before exit: the flag, else 30 when `--screenshot` is set, else none.
    pub fn effective_exit_after_frames(&self) -> Option<u32> {
        self.exit_after_frames
            .or_else(|| self.screenshot.as_ref().map(|_| DEFAULT_SCREENSHOT_FRAMES))
    }
}

/// Accept only the five level names (case-insensitive); returns the lowercase name.
fn parse_log_level(raw: &str) -> Result<String, String> {
    let lower = raw.to_ascii_lowercase();
    match lower.as_str() {
        "error" | "warn" | "info" | "debug" | "trace" => Ok(lower),
        _ => Err(format!(
            "invalid log level {raw:?} (use error, warn, info, debug or trace)"
        )),
    }
}
