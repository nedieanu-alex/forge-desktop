use std::collections::{HashMap, HashSet};
use std::io::Read;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use forge_paths::fence::ProcessFence;

const LOG_COMMITS: &str = "500";

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct FileAttn {
    pub last: u64,
    pub count: u32,
}

#[derive(Debug, Default)]
pub struct Attention {
    files: HashMap<String, FileAttn>,
    uncommitted: HashSet<String>,
    head: Option<String>,
    max_count: u32,
    prefix: String,
    log_runs: AtomicUsize,
    now: u64,
}

pub fn now_secs() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

pub const GIT_TIMEOUT: Duration = Duration::from_secs(20);
pub const GIT_MAX_OUT: u64 = 16 << 20;

pub fn run_bounded(mut cmd: Command, timeout: Duration, cap: u64) -> Option<Vec<u8>> {
    cmd.stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null());
    let mut child = cmd.spawn().ok()?;
    let stdout = child.stdout.take()?;
    let reader = std::thread::spawn(move || {
        let mut buf = Vec::new();
        let _ = stdout.take(cap + 1).read_to_end(&mut buf);
        buf
    });
    let deadline = Instant::now() + timeout;
    while !reader.is_finished() {
        if Instant::now() >= deadline {
            let _ = child.kill();
            let _ = child.wait();
            let _ = reader.join();
            return None;
        }
        std::thread::sleep(Duration::from_millis(5));
    }
    let buf = reader.join().ok()?;
    if buf.len() as u64 > cap {
        let _ = child.kill();
        let _ = child.wait();
        return None;
    }
    child.wait().ok()?.success().then_some(buf)
}

fn git_output(fence: &ProcessFence, root: &Path, args: &[&str]) -> Option<Vec<u8>> {
    if !forge_git::config_risk(fence, root).ok()?.tree.is_empty() {
        return None;
    }
    let mut cmd = fence.command("git");
    cmd.current_dir(root).arg("--no-optional-locks");
    for setting in forge_git::SAFE_CONFIG {
        cmd.arg("-c").arg(setting);
    }
    cmd.args(["-c", "core.quotepath=off"])
        .args(args)
        .env("GIT_TERMINAL_PROMPT", "0")
        .env("GIT_NO_LAZY_FETCH", "1");
    run_bounded(cmd, GIT_TIMEOUT, GIT_MAX_OUT)
}

fn gitdir(root: &Path) -> Option<PathBuf> {
    let dot = root.join(".git");
    if dot.is_dir() {
        return Some(dot);
    }
    let text = std::fs::read_to_string(&dot).ok()?;
    let rest = text.trim().strip_prefix("gitdir:")?.trim();
    let p = PathBuf::from(rest);
    Some(if p.is_absolute() { p } else { root.join(p) })
}

pub fn head_id(root: &Path) -> Option<String> {
    let dir = gitdir(root)?;
    let head = std::fs::read_to_string(dir.join("HEAD")).ok()?;
    let head = head.trim();
    let Some(reference) = head.strip_prefix("ref:") else {
        return Some(head.to_string());
    };
    let reference = reference.trim();
    let common = std::fs::read_to_string(dir.join("commondir"))
        .ok()
        .map(|c| {
            let p = PathBuf::from(c.trim());
            if p.is_absolute() { p } else { dir.join(p) }
        })
        .unwrap_or_else(|| dir.clone());
    for base in [&dir, &common] {
        if let Ok(sha) = std::fs::read_to_string(base.join(reference)) {
            return Some(format!("{reference}@{}", sha.trim()));
        }
    }
    if let Ok(packed) = std::fs::read_to_string(common.join("packed-refs")) {
        for line in packed.lines() {
            if let Some((sha, name)) = line.split_once(' ')
                && name == reference
            {
                return Some(format!("{reference}@{sha}"));
            }
        }
    }
    Some(reference.to_string())
}

impl Attention {
    pub fn load(fence: &ProcessFence, root: &Path) -> Attention {
        let mut a = Attention {
            now: now_secs(),
            ..Attention::default()
        };
        a.prefix = git_output(fence, root, &["rev-parse", "--show-prefix"])
            .map(|b| String::from_utf8_lossy(&b).trim().to_string())
            .unwrap_or_default();
        a.read_log(fence, root);
        a.read_status(fence, root);
        a.head = head_id(root);
        a
    }

    pub fn log_runs(&self) -> usize {
        self.log_runs.load(Ordering::SeqCst)
    }

    pub fn head(&self) -> Option<&str> {
        self.head.as_deref()
    }

    fn read_log(&mut self, fence: &ProcessFence, root: &Path) {
        self.log_runs.fetch_add(1, Ordering::SeqCst);
        self.files.clear();
        self.max_count = 0;
        let Some(out) = git_output(
            fence,
            root,
            &[
                "log",
                "--no-ext-diff",
                "--no-textconv",
                "--name-only",
                "--format=%ct",
                "--relative",
                "-n",
                LOG_COMMITS,
            ],
        ) else {
            return;
        };
        let text = String::from_utf8_lossy(&out);
        let mut ts = 0u64;
        for line in text.lines() {
            let line = line.trim_end();
            if line.is_empty() {
                continue;
            }
            if line.bytes().all(|b| b.is_ascii_digit()) {
                ts = line.parse().unwrap_or(0);
                continue;
            }
            let e = self.files.entry(line.replace('\\', "/")).or_default();
            if ts > e.last {
                e.last = ts;
            }
            e.count += 1;
            self.max_count = self.max_count.max(e.count);
        }
    }

    fn read_status(&mut self, fence: &ProcessFence, root: &Path) {
        self.uncommitted.clear();
        let Some(out) = git_output(
            fence,
            root,
            &["status", "--porcelain=v1", "-z", "-uall", "--no-renames"],
        ) else {
            return;
        };
        for entry in out.split(|b| *b == 0) {
            if entry.len() < 4 {
                continue;
            }
            let path = String::from_utf8_lossy(&entry[3..]).replace('\\', "/");
            if let Some(rel) = path.strip_prefix(&self.prefix) {
                self.uncommitted.insert(rel.to_string());
            }
        }
    }

    pub fn refresh(&mut self, fence: &ProcessFence, root: &Path) -> bool {
        let head = head_id(root);
        self.now = now_secs();
        if head == self.head {
            return false;
        }
        self.head = head;
        self.read_log(fence, root);
        self.read_status(fence, root);
        true
    }

    pub fn mark_changed(&mut self, path: &str) {
        self.uncommitted.insert(path.to_string());
    }

    pub fn is_uncommitted(&self, path: &str) -> bool {
        self.uncommitted.contains(path)
    }

    pub fn z_file(&self, path: &str) -> f32 {
        let mut z = 0.0;
        if let Some(a) = self.files.get(path) {
            let age_days = self.now.saturating_sub(a.last) as f32 / 86_400.0;
            z += 0.45 * (-age_days / 30.0).exp();
            if self.max_count > 0 {
                z += 0.15 * (a.count as f32).ln_1p() / (self.max_count as f32).ln_1p();
            }
        }
        if self.uncommitted.contains(path) {
            z += 0.15;
        }
        z
    }

    pub fn tracked_files(&self) -> usize {
        self.files.len()
    }
}
