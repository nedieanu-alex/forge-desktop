use std::fmt::Write as _;
use std::io::Write as _;
use std::panic::PanicHookInfo;
use std::path::PathBuf;
use std::sync::OnceLock;
use std::sync::atomic::{AtomicU8, AtomicU32, Ordering};

use forge_core::now_ms;
use forge_core::surface::plugins::redact_secrets;
use forge_daemon::crash_view::{
    KEEP_DEFAULT, MARKED_KINDS, MAX_REPORT_BYTES, marker_name, prune, read_keep, reap_markers,
    report_name, utc_parts,
};
use forge_daemon::doctor::Home;
use forge_paths::DataDir;

const MAX_REPORTS_PER_RUN: u32 = 3;
const MESSAGE_MAX_BYTES: usize = 2 * 1024;
const FRAMES_MAX: usize = 100;
const CUT_MARK: &str = "\n[report cut at 64 KiB]\n";

struct Context {
    dir: PathBuf,
    kind: String,
    pid: u32,
    home: Home,
    build: Option<String>,
}

static CONTEXT: OnceLock<Context> = OnceLock::new();
thread_local! {
    static IN_HOOK: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}
static WRITTEN: AtomicU32 = AtomicU32::new(0);
static KEEP: AtomicU8 = AtomicU8::new(KEEP_DEFAULT);

pub fn install(data: &DataDir, kind: &str) {
    let dir = data.crashes_path();
    let context = Context {
        dir: dir.clone(),
        kind: kind.to_owned(),
        pid: std::process::id(),
        home: Home::current(),
        build: forge_daemon::own_build_identity(),
    };
    if CONTEXT.set(context).is_err() {
        return;
    }
    KEEP.store(read_keep(&dir), Ordering::SeqCst);
    if std::fs::create_dir_all(&dir).is_ok() {
        reap_markers(&dir);
        if MARKED_KINDS.contains(&kind) {
            let _ = std::fs::write(dir.join(marker_name(kind, std::process::id())), b"");
        }
        prune(&dir, KEEP.load(Ordering::SeqCst));
    }
    let previous = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |info| {
        on_panic(info);
        previous(info);
    }));
}

pub fn clean_exit(data: &DataDir, kind: &str) {
    let _ = std::fs::remove_file(
        data.crashes_path()
            .join(marker_name(kind, std::process::id())),
    );
}

fn on_panic(info: &PanicHookInfo<'_>) {
    let Some(context) = CONTEXT.get() else {
        return;
    };
    if IN_HOOK.try_with(|flag| flag.replace(true)).unwrap_or(true) {
        return;
    }
    if WRITTEN.fetch_add(1, Ordering::SeqCst) < MAX_REPORTS_PER_RUN {
        let text = report_text(context, info);
        write_report(context, &text);
    }
    let _ = IN_HOOK.try_with(|flag| flag.set(false));
}

fn message_of(info: &PanicHookInfo<'_>) -> String {
    let payload = info.payload();
    let raw = if let Some(text) = payload.downcast_ref::<&str>() {
        (*text).to_owned()
    } else if let Some(text) = payload.downcast_ref::<String>() {
        text.clone()
    } else {
        "<a panic payload that is not text>".to_owned()
    };
    cut_bytes(&raw, MESSAGE_MAX_BYTES)
}

fn report_text(context: &Context, info: &PanicHookInfo<'_>) -> String {
    let (year, month, day, hour, minute, second) = utc_parts(now_ms());
    let thread = std::thread::current();
    let place = info.location().map_or_else(
        || "an unknown place".to_owned(),
        |at| format!("{}:{}:{}", at.file(), at.line(), at.column()),
    );
    let mut text = format!(
        "Forge {} build {} · {} {} · process {} · pid {} · thread {} · {year:04}-{month:02}-{day:02} {hour:02}:{minute:02}:{second:02} UTC\n",
        env!("CARGO_PKG_VERSION"),
        context.build.as_deref().unwrap_or("unknown"),
        std::env::consts::OS,
        std::env::consts::ARCH,
        context.kind,
        context.pid,
        thread.name().unwrap_or("unnamed"),
    );
    let _ = writeln!(text, "panicked at {place}");
    let _ = writeln!(text, "{}", message_of(info));
    let backtrace = std::backtrace::Backtrace::force_capture().to_string();
    let _ = writeln!(text, "\nbacktrace:\n{}", cut_frames(&backtrace, FRAMES_MAX));
    finish(&context.home.short(&redact_secrets(&text)))
}

pub fn finish(text: &str) -> String {
    if text.len() <= MAX_REPORT_BYTES {
        return text.to_owned();
    }
    let mut out = cut_bytes(text, MAX_REPORT_BYTES - CUT_MARK.len());
    out.push_str(CUT_MARK);
    out
}

fn cut_bytes(text: &str, max: usize) -> String {
    if text.len() <= max {
        return text.to_owned();
    }
    let mut end = max;
    while !text.is_char_boundary(end) {
        end = end.saturating_sub(1);
    }
    text.get(..end).unwrap_or_default().to_owned()
}

pub fn cut_frames(backtrace: &str, max_frames: usize) -> String {
    let mut frames = 0usize;
    let mut out = String::new();
    for line in backtrace.lines() {
        let trimmed = line.trim_start();
        let starts_frame = trimmed
            .split_once(':')
            .is_some_and(|(n, _)| !n.is_empty() && n.bytes().all(|b| b.is_ascii_digit()));
        if starts_frame {
            frames += 1;
            if frames > max_frames {
                out.push_str("  [more frames cut]\n");
                break;
            }
        }
        out.push_str(line);
        out.push('\n');
    }
    out
}

fn write_report(context: &Context, text: &str) {
    if std::fs::create_dir_all(&context.dir).is_err() {
        return;
    }
    let base = now_ms();
    for bump in 0..MAX_REPORTS_PER_RUN + 1 {
        let name = report_name(base + i64::from(bump) * 1_000, &context.kind, context.pid);
        let opened = std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(context.dir.join(&name));
        match opened {
            Ok(mut file) => {
                let _ = file.write_all(text.as_bytes());
                prune(&context.dir, KEEP.load(Ordering::SeqCst));
                return;
            }
            Err(err) if err.kind() == std::io::ErrorKind::AlreadyExists => {}
            Err(_) => return,
        }
    }
}
