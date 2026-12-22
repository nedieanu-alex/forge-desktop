//! Logging setup: stderr always, a rolling file under `<data-dir>/logs` when a data folder is given.

use std::fs::{File, OpenOptions};
use std::io::{self, Write as _};
use std::path::{Path, PathBuf};

use anyhow::Context as _;
use forge_paths::DataDir;
use tracing::level_filters::LevelFilter;
use tracing_appender::non_blocking::WorkerGuard;
use tracing_subscriber::Layer;
use tracing_subscriber::layer::SubscriberExt as _;
use tracing_subscriber::registry::LookupSpan;
use tracing_subscriber::util::SubscriberInitExt as _;

/// Forge keeps at most five log files of two MiB each per process kind (`forge`, `daemon`).
const MAX_LOG_FILE_BYTES: u64 = 2 * 1024 * 1024;
const MAX_LOG_FILES: usize = 5;

struct SizeCappedAppender {
    dir: PathBuf,
    prefix: String,
    max_file_bytes: u64,
    max_files: usize,
    file: Option<File>,
    written: u64,
    sequence: u64,
}

impl SizeCappedAppender {
    fn new(dir: &Path, prefix: &str, max_file_bytes: u64, max_files: usize) -> io::Result<Self> {
        std::fs::create_dir_all(dir)?;
        let mut appender = Self {
            dir: dir.to_path_buf(),
            prefix: prefix.to_owned(),
            max_file_bytes,
            max_files,
            file: None,
            written: 0,
            sequence: 0,
        };
        appender.sequence = appender.highest_sequence();
        if appender
            .base_path()
            .metadata()
            .map(|metadata| metadata.len())
            .unwrap_or(0)
            >= max_file_bytes
        {
            appender.rotate_closed()?;
        }
        appender.open_base()?;
        let active = appender.base_path();
        appender.prune(appender.max_files, Some(&active));
        Ok(appender)
    }

    fn date() -> String {
        let date = time::OffsetDateTime::now_utc().date();
        format!(
            "{:04}-{:02}-{:02}",
            date.year(),
            u8::from(date.month()),
            date.day()
        )
    }

    fn base_path(&self) -> PathBuf {
        self.dir
            .join(format!("{}.{}.log", self.prefix, Self::date()))
    }

    fn rotated_path(&self, sequence: u64) -> PathBuf {
        self.dir
            .join(format!("{}.{}.{}.log", self.prefix, Self::date(), sequence))
    }

    fn highest_sequence(&self) -> u64 {
        let stem = format!("{}.{}.", self.prefix, Self::date());
        std::fs::read_dir(&self.dir)
            .ok()
            .into_iter()
            .flatten()
            .filter_map(|entry| entry.ok())
            .filter_map(|entry| entry.file_name().to_str().map(str::to_owned))
            .filter_map(|name| {
                name.strip_prefix(&stem)?
                    .strip_suffix(".log")?
                    .parse::<u64>()
                    .ok()
            })
            .max()
            .unwrap_or(0)
    }

    fn open_base(&mut self) -> io::Result<()> {
        let path = self.base_path();
        let file = OpenOptions::new().create(true).append(true).open(&path)?;
        self.written = file.metadata()?.len();
        self.file = Some(file);
        Ok(())
    }

    fn rotate_closed(&mut self) -> io::Result<()> {
        self.sequence += 1;
        let base = self.base_path();
        if base.exists() {
            std::fs::rename(base, self.rotated_path(self.sequence))?;
        }
        self.prune(self.max_files.saturating_sub(1), None);
        Ok(())
    }

    fn rotate(&mut self) -> io::Result<()> {
        if let Some(mut file) = self.file.take() {
            file.flush()?;
        }
        self.rotate_closed()?;
        self.open_base()
    }

    fn prune(&self, capacity: usize, protect: Option<&Path>) {
        let mut files: Vec<(std::time::SystemTime, PathBuf)> = std::fs::read_dir(&self.dir)
            .ok()
            .into_iter()
            .flatten()
            .filter_map(|entry| entry.ok())
            .filter_map(|entry| {
                let path = entry.path();
                let name = path.file_name()?.to_str()?;
                if !name.starts_with(&self.prefix) || !name.ends_with(".log") {
                    return None;
                }
                let modified = entry.metadata().ok()?.modified().ok()?;
                Some((modified, path))
            })
            .collect();
        files.sort_by_key(|(modified, _)| *modified);
        while files.len() > capacity {
            let Some(index) = files
                .iter()
                .position(|(_, path)| Some(path.as_path()) != protect)
            else {
                break;
            };
            let (_, path) = files.remove(index);
            let _ = std::fs::remove_file(path);
        }
    }
}

impl io::Write for SizeCappedAppender {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        if buf.is_empty() {
            return Ok(0);
        }
        if self.written >= self.max_file_bytes {
            self.rotate()?;
        }
        let room = self.max_file_bytes.saturating_sub(self.written);
        let count = room.min(buf.len() as u64) as usize;
        if count == 0 {
            return Err(io::Error::new(
                io::ErrorKind::WriteZero,
                "the log file size cap is zero",
            ));
        }
        let file = self
            .file
            .as_mut()
            .ok_or_else(|| io::Error::new(io::ErrorKind::BrokenPipe, "the log file is not open"))?;
        let written = file.write(&buf[..count])?;
        self.written += written as u64;
        Ok(written)
    }

    fn flush(&mut self) -> io::Result<()> {
        match self.file.as_mut() {
            Some(file) => file.flush(),
            None => Ok(()),
        }
    }
}

pub struct LogGuard {
    _file: Option<WorkerGuard>,
}

/// Build the size-capped rolling file layer (`forge*.log`, five files of at most 2 MiB kept)
/// writing into `dir`.
///
/// The returned guard flushes the background writer when dropped.
pub fn file_layer<S>(dir: &Path, prefix: &str) -> anyhow::Result<(impl Layer<S>, WorkerGuard)>
where
    S: tracing::Subscriber + for<'a> LookupSpan<'a>,
{
    file_layer_with_limits(dir, prefix, MAX_LOG_FILE_BYTES, MAX_LOG_FILES)
}

/// Like [`file_layer`], with explicit caps so the size test does not write megabytes.
fn file_layer_with_limits<S>(
    dir: &Path,
    prefix: &str,
    max_file_bytes: u64,
    max_files: usize,
) -> anyhow::Result<(impl Layer<S>, WorkerGuard)>
where
    S: tracing::Subscriber + for<'a> LookupSpan<'a>,
{
    let appender = SizeCappedAppender::new(dir, prefix, max_file_bytes, max_files)
        .context("cannot open the log file")?;
    let (writer, guard) = tracing_appender::non_blocking(appender);
    let layer = tracing_subscriber::fmt::layer()
        .with_ansi(false)
        .with_writer(writer);
    Ok((layer, guard))
}

/// Install the global tracing subscriber.
///
/// Returns an error (never panics) if a global subscriber is already installed.
pub fn init(data: Option<&DataDir>, level: LevelFilter, prefix: &str) -> anyhow::Result<LogGuard> {
    let (file_layer, guard) = match data {
        Some(dir) => {
            let logs = dir.logs_dir().context("cannot create the logs folder")?;
            let (layer, guard) = file_layer(&logs, prefix)?;
            (Some(layer), Some(guard))
        }
        None => (None, None),
    };
    tracing_subscriber::registry()
        .with(level)
        .with(tracing_subscriber::fmt::layer().with_writer(std::io::stderr))
        .with(file_layer)
        .try_init()
        .context("cannot install the log subscriber")?;
    if data.is_none() {
        tracing::debug!("no data folder: file logging off");
    }
    Ok(LogGuard { _file: guard })
}
