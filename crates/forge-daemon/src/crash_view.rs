use std::io::Read as _;
use std::path::Path;

use forge_core::UnixMs;
use forge_core::ipc_health::{CrashRow, CrashSummary, HealthReply, NO_DETAILS_LINE};
use forge_core::surface::plugins::redact_secrets;

use crate::server::Shared;

pub const MAX_REPORT_BYTES: usize = 64 * 1024;
pub const MARKER_PREFIX: &str = ".running-";
pub const SEEN_FILE: &str = ".seen";
pub const MARKED_KINDS: [&str; 2] = ["window", "daemon"];
const SCAN_LIMIT: usize = 500;
const FIRST_LINE_CHARS: usize = 160;
const VALID_SHOWN: usize = 5;

pub fn report_name(at_ms: UnixMs, process: &str, pid: u32) -> String {
    let (year, month, day, hour, minute, second) = utc_parts(at_ms);
    format!("{year:04}{month:02}{day:02}-{hour:02}{minute:02}{second:02}-{process}-{pid}.txt")
}

pub fn marker_name(process: &str, pid: u32) -> String {
    format!("{MARKER_PREFIX}{process}-{pid}")
}

pub fn parse_report_name(name: &str) -> Option<(UnixMs, String, u32)> {
    let stem = name.strip_suffix(".txt")?;
    let (date, rest) = stem.split_once('-')?;
    let (time, rest) = rest.split_once('-')?;
    let (process, pid) = rest.rsplit_once('-')?;
    let digits =
        |text: &str, len: usize| text.len() == len && text.bytes().all(|b| b.is_ascii_digit());
    if !digits(date, 8)
        || !digits(time, 6)
        || process.is_empty()
        || !process
            .chars()
            .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-')
    {
        return None;
    }
    let num = |text: Option<&str>| text?.parse::<i64>().ok();
    let at = utc_ms(
        num(date.get(..4))?,
        num(date.get(4..6))?,
        num(date.get(6..8))?,
        num(time.get(..2))?,
        num(time.get(2..4))?,
        num(time.get(4..6))?,
    )?;
    Some((at, process.to_owned(), pid.parse::<u32>().ok()?))
}

pub fn utc_parts(ms: UnixMs) -> (i64, i64, i64, i64, i64, i64) {
    let secs = ms.div_euclid(1_000);
    let days = secs.div_euclid(86_400);
    let rem = secs.rem_euclid(86_400);
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1_460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = doy - (153 * mp + 2) / 5 + 1;
    let month = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = yoe + era * 400 + i64::from(month <= 2);
    (year, month, day, rem / 3_600, rem % 3_600 / 60, rem % 60)
}

pub fn utc_ms(
    year: i64,
    month: i64,
    day: i64,
    hour: i64,
    minute: i64,
    second: i64,
) -> Option<UnixMs> {
    if !(1..=12).contains(&month)
        || !(1..=31).contains(&day)
        || !(0..24).contains(&hour)
        || !(0..60).contains(&minute)
        || !(0..60).contains(&second)
    {
        return None;
    }
    let y = if month <= 2 { year - 1 } else { year };
    let era = y.div_euclid(400);
    let yoe = y - era * 400;
    let doy = (153 * (if month > 2 { month - 3 } else { month + 9 }) + 2) / 5 + day - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    let days = era * 146_097 + doe - 719_468;
    Some((days * 86_400 + hour * 3_600 + minute * 60 + second) * 1_000)
}

fn first_line_of(text: &str) -> String {
    let mut lines = text.lines();
    let head = lines.next().unwrap_or_default();
    let line = match (lines.next(), lines.next()) {
        (Some(place), Some(message)) if place.starts_with("panicked at") => {
            format!("{place}: {message}")
        }
        (Some(place), _) if place.starts_with("panicked at") => place.to_owned(),
        _ => head.to_owned(),
    };
    redact_secrets(&line.chars().take(FIRST_LINE_CHARS).collect::<String>())
}

fn read_capped(path: &Path) -> std::io::Result<Vec<u8>> {
    let mut bytes = Vec::new();
    std::fs::File::open(path)?
        .take(MAX_REPORT_BYTES as u64)
        .read_to_end(&mut bytes)?;
    Ok(bytes)
}

pub fn list_dir(dir: &Path) -> Vec<CrashRow> {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return Vec::new();
    };
    let mut rows: Vec<CrashRow> = entries
        .filter_map(Result::ok)
        .take(SCAN_LIMIT)
        .filter_map(|entry| {
            let name = entry.file_name().into_string().ok()?;
            let (at_ms, process, _) = parse_report_name(&name)?;
            let meta = entry.metadata().ok().filter(std::fs::Metadata::is_file)?;
            let head = read_capped(&entry.path()).unwrap_or_default();
            Some(CrashRow {
                first_line: first_line_of(&String::from_utf8_lossy(&head)),
                bytes: meta.len(),
                name,
                at_ms,
                process,
            })
        })
        .collect();
    rows.sort_by(|a, b| b.at_ms.cmp(&a.at_ms).then_with(|| b.name.cmp(&a.name)));
    rows
}

struct ReportFile {
    at_ms: UnixMs,
    name: String,
    process: String,
    pid: u32,
}

fn report_files(dir: &Path) -> Vec<ReportFile> {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return Vec::new();
    };
    let mut files: Vec<ReportFile> = entries
        .filter_map(Result::ok)
        .take(SCAN_LIMIT)
        .filter_map(|entry| {
            let name = entry.file_name().into_string().ok()?;
            let (at_ms, process, pid) = parse_report_name(&name)?;
            entry.metadata().ok().filter(std::fs::Metadata::is_file)?;
            Some(ReportFile {
                at_ms,
                name,
                process,
                pid,
            })
        })
        .collect();
    files.sort_by(|a, b| b.at_ms.cmp(&a.at_ms).then_with(|| b.name.cmp(&a.name)));
    files
}

struct Marker {
    process: String,
    pid: u32,
    path: std::path::PathBuf,
    modified: Option<std::time::SystemTime>,
}

fn markers(dir: &Path) -> Vec<Marker> {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return Vec::new();
    };
    entries
        .filter_map(Result::ok)
        .take(SCAN_LIMIT)
        .filter_map(|entry| {
            let name = entry.file_name().into_string().ok()?;
            let rest = name.strip_prefix(MARKER_PREFIX)?;
            let (process, pid) = rest.rsplit_once('-')?;
            Some(Marker {
                process: process.to_owned(),
                pid: pid.parse::<u32>().ok()?,
                path: entry.path(),
                modified: entry.metadata().ok().and_then(|meta| meta.modified().ok()),
            })
        })
        .collect()
}

fn write_stub(dir: &Path, marker: &Marker) -> bool {
    let base = marker
        .modified
        .and_then(|at| at.duration_since(std::time::UNIX_EPOCH).ok())
        .and_then(|since| i64::try_from(since.as_millis()).ok())
        .unwrap_or_else(forge_core::now_ms);
    let body = format!(
        "{NO_DETAILS_LINE}\nprocess {} · pid {}\nthe process ended without a clean exit and wrote no report\n",
        marker.process, marker.pid
    );
    for bump in 0..5 {
        let name = report_name(base + bump * 1_000, &marker.process, marker.pid);
        let opened = std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(dir.join(name));
        match opened {
            Ok(mut file) => {
                use std::io::Write as _;
                return file.write_all(body.as_bytes()).is_ok();
            }
            Err(err) if err.kind() == std::io::ErrorKind::AlreadyExists => {}
            Err(_) => return false,
        }
    }
    false
}

pub fn reap_markers(dir: &Path) {
    let reports = report_files(dir);
    for marker in markers(dir) {
        if forge_paths::os::process_alive(marker.pid) {
            continue;
        }
        let reported = reports
            .iter()
            .any(|row| row.process == marker.process && row.pid == marker.pid);
        if reported || write_stub(dir, &marker) {
            let _ = std::fs::remove_file(&marker.path);
        }
    }
}

pub fn read_seen(dir: &Path) -> String {
    std::fs::read_to_string(dir.join(SEEN_FILE))
        .map(|text| text.trim().to_owned())
        .unwrap_or_default()
}

pub fn acknowledge(dir: &Path, name: &str) -> bool {
    if parse_report_name(name).is_none() || !dir.join(name).is_file() {
        return false;
    }
    if read_seen(dir).as_str() >= name {
        return true;
    }
    std::fs::write(dir.join(SEEN_FILE), name).is_ok()
}

fn unseen_rows<'a>(seen: &'a str, rows: &'a [CrashRow]) -> impl Iterator<Item = &'a CrashRow> {
    rows.iter().filter(move |row| row.name.as_str() > seen)
}

pub fn summary(dir: &Path) -> CrashSummary {
    reap_markers(dir);
    let rows = list_dir(dir);
    let seen = read_seen(dir);
    let closed_unexpectedly =
        unseen_rows(&seen, &rows).any(|row| row.first_line.starts_with(NO_DETAILS_LINE));
    let unseen = unseen_rows(&seen, &rows).next().is_some();
    CrashSummary {
        count: u32::try_from(rows.len()).unwrap_or(u32::MAX),
        closed_unexpectedly,
        unseen,
        newest: rows.into_iter().next(),
    }
}

pub enum ReadOutcome {
    Text(String),
    NoSuch { valid: Vec<String> },
}

pub fn read_report(dir: &Path, name: &str) -> ReadOutcome {
    let rows = list_dir(dir);
    if !rows.iter().any(|row| row.name == name) {
        return ReadOutcome::NoSuch {
            valid: rows
                .into_iter()
                .take(VALID_SHOWN)
                .map(|row| row.name)
                .collect(),
        };
    }
    let bytes = read_capped(&dir.join(name)).unwrap_or_default();
    ReadOutcome::Text(redact_secrets(&String::from_utf8_lossy(&bytes)))
}

pub const KEEP_DEFAULT: u8 = 10;
pub const KEEP_FILE: &str = ".keep";

pub fn read_keep(dir: &Path) -> u8 {
    std::fs::read_to_string(dir.join(KEEP_FILE))
        .ok()
        .and_then(|text| text.trim().parse::<u8>().ok())
        .filter(|keep| (1..=50).contains(keep))
        .unwrap_or(KEEP_DEFAULT)
}

pub fn prune(dir: &Path, keep: u8) {
    let keep = usize::from(keep.clamp(1, 50));
    for row in report_files(dir).into_iter().skip(keep) {
        let _ = std::fs::remove_file(dir.join(row.name));
    }
    let mut dead: Vec<Marker> = markers(dir)
        .into_iter()
        .filter(|marker| !forge_paths::os::process_alive(marker.pid))
        .collect();
    dead.sort_by_key(|marker| std::cmp::Reverse(marker.modified));
    for marker in dead.into_iter().skip(keep) {
        let _ = std::fs::remove_file(marker.path);
    }
}

pub(crate) async fn sync_keep(shared: &Shared) {
    let wanted = match crate::settings_wire::value(
        shared,
        forge_core::ProjectId(0),
        forge_core::settings::CRASH_KEEP,
    )
    .await
    {
        Ok(Some(value)) => value
            .as_u64()
            .and_then(|keep| u8::try_from(keep).ok())
            .filter(|keep| (1..=50).contains(keep)),
        _ => None,
    };
    let Some(wanted) = wanted else {
        return;
    };
    let dir = shared.data.crashes_path();
    let _ = tokio::task::spawn_blocking(move || {
        if (dir.is_dir() || wanted != KEEP_DEFAULT) && read_keep(&dir) != wanted {
            if std::fs::create_dir_all(&dir).is_err() {
                return;
            }
            let _ = std::fs::write(dir.join(KEEP_FILE), wanted.to_string());
        }
        if dir.is_dir() {
            prune(&dir, wanted);
        }
    })
    .await;
}

pub(crate) async fn list(shared: &Shared) -> Result<Vec<CrashRow>, Box<HealthReply>> {
    let dir = shared.data.crashes_path();
    tokio::task::spawn_blocking(move || list_dir(&dir))
        .await
        .map_err(|err| {
            Box::new(HealthReply::Unavailable {
                reason: format!("the crash reports could not be listed: {err}"),
            })
        })
}

fn gone(err: tokio::task::JoinError) -> Box<HealthReply> {
    Box::new(HealthReply::Unavailable {
        reason: format!("the crash reports could not be read: {err}"),
    })
}

pub(crate) async fn summary_of(shared: &Shared) -> Result<CrashSummary, Box<HealthReply>> {
    let dir = shared.data.crashes_path();
    tokio::task::spawn_blocking(move || summary(&dir))
        .await
        .map_err(gone)
}

pub(crate) async fn ack(shared: &Shared, name: &str) -> Result<CrashSummary, Box<HealthReply>> {
    let dir = shared.data.crashes_path();
    let wanted = name.to_owned();
    let found = tokio::task::spawn_blocking(move || {
        let done = acknowledge(&dir, &wanted);
        (done, summary(&dir), list_dir(&dir))
    })
    .await
    .map_err(gone)?;
    match found {
        (true, summary, _) => Ok(summary),
        (false, _, rows) => Err(Box::new(HealthReply::NoSuchCrash {
            name: name.to_owned(),
            valid: rows
                .into_iter()
                .take(VALID_SHOWN)
                .map(|row| row.name)
                .collect(),
        })),
    }
}

pub(crate) async fn read(shared: &Shared, name: &str) -> Result<String, Box<HealthReply>> {
    let dir = shared.data.crashes_path();
    let wanted = name.to_owned();
    let outcome = tokio::task::spawn_blocking(move || read_report(&dir, &wanted))
        .await
        .map_err(|err| {
            Box::new(HealthReply::Unavailable {
                reason: format!("the crash report could not be read: {err}"),
            })
        })?;
    match outcome {
        ReadOutcome::Text(text) => Ok(text),
        ReadOutcome::NoSuch { valid } => Err(Box::new(HealthReply::NoSuchCrash {
            name: name.to_owned(),
            valid,
        })),
    }
}
