use std::collections::HashMap;
use std::ffi::{OsStr, OsString};
use std::path::{Path, PathBuf};
use std::sync::{Mutex, OnceLock, PoisonError};
use std::time::SystemTime;

use forge_paths::fence::ProcessFence;

pub const SAFE_CONFIG: [&str; 16] = [
    "core.fsmonitor=false",
    "core.pager=cat",
    "core.askPass=",
    "diff.external=",
    "log.showSignature=false",
    "merge.verifySignatures=false",
    "commit.gpgsign=false",
    "tag.gpgsign=false",
    "tag.forceSignAnnotated=false",
    "push.gpgSign=false",
    "protocol.ext.allow=never",
    "submodule.recurse=false",
    "fetch.recurseSubmodules=false",
    "gc.auto=0",
    "maintenance.auto=false",
    "safe.bareRepository=explicit",
];

const SUBMODULE_DEPTH: u8 = 5;

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ConfigRisk {
    pub tree: Vec<String>,
    pub network: Vec<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Reach {
    Tree,
    Network,
}

type Stamp = Option<(Option<SystemTime>, u64)>;

#[derive(Clone, Default)]
struct Cached {
    watched: Vec<(PathBuf, Stamp)>,
    risk: ConfigRisk,
    unlisted: Vec<String>,
    promisor: bool,
}

fn cache() -> &'static Mutex<HashMap<PathBuf, Cached>> {
    static CACHE: OnceLock<Mutex<HashMap<PathBuf, Cached>>> = OnceLock::new();
    CACHE.get_or_init(Mutex::default)
}

fn stamp(path: &Path) -> Stamp {
    let meta = std::fs::metadata(path).ok()?;
    if meta.is_dir() {
        return Some((None, 0));
    }
    Some((meta.modified().ok(), meta.len()))
}

pub fn config_risk(fence: &ProcessFence, dir: &Path) -> std::io::Result<ConfigRisk> {
    Ok(lookup(&|| Ok(fence.clone()), dir)?.1.risk)
}

pub fn agent_risk(
    dir: &Path,
    other_configs: &[PathBuf],
    fence: &dyn Fn() -> std::io::Result<ProcessFence>,
) -> std::io::Result<Vec<String>> {
    let mut keys = Vec::new();
    if bare_layout(dir) {
        push_new(&mut keys, "a bare repository layout");
    }
    if dir.ancestors().any(|up| up.join(".git").exists()) {
        let (is_repo, found) = lookup(fence, dir)?;
        if !is_repo {
            push_new(&mut keys, "an unreadable git directory");
        }
        for key in [found.risk.tree, found.risk.network, found.unlisted].concat() {
            push_new(&mut keys, &key);
        }
    }
    for file in other_configs.iter().filter(|file| file.exists()) {
        let mut found = Cached::default();
        read_config(&fence()?, dir, file, None, &mut found)?;
        for key in [found.risk.tree, found.risk.network, found.unlisted].concat() {
            push_new(&mut keys, &key);
        }
    }
    Ok(keys)
}

fn bare_layout(dir: &Path) -> bool {
    dir.ancestors()
        .take_while(|up| !up.join(".git").exists())
        .any(|up| {
            up.join("HEAD").is_file()
                && (up.join("objects").is_dir() || up.join("commondir").is_file())
        })
}

fn lookup(
    fence: &dyn Fn() -> std::io::Result<ProcessFence>,
    dir: &Path,
) -> std::io::Result<(bool, Cached)> {
    let hit = cache()
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .get(dir)
        .cloned();
    if let Some(hit) = hit
        && hit.watched.iter().all(|(path, seen)| stamp(path) == *seen)
    {
        return Ok((true, hit));
    }
    let mut found = Cached::default();
    found
        .watched
        .push((dir.join(".git"), stamp(&dir.join(".git"))));
    let is_repo = scan(&fence()?, dir, 0, &mut found)?;
    if found.promisor {
        for key in std::mem::take(&mut found.risk.network) {
            push_new(&mut found.risk.tree, &key);
        }
    }
    let mut cache = cache().lock().unwrap_or_else(PoisonError::into_inner);
    if is_repo {
        cache.insert(dir.to_path_buf(), found.clone());
    } else {
        cache.remove(dir);
    }
    Ok((is_repo, found))
}

fn query(fence: &ProcessFence, dir: &Path, args: &[&OsStr]) -> std::io::Result<Option<Vec<u8>>> {
    let mut cmd = fence.command("git");
    cmd.current_dir(dir);
    for setting in SAFE_CONFIG {
        cmd.arg("-c").arg(setting);
    }
    cmd.args(args)
        .env("GIT_TERMINAL_PROMPT", "0")
        .env("GIT_NO_LAZY_FETCH", "1");
    let out = cmd.output()?;
    Ok(out.status.success().then_some(out.stdout))
}

fn scan(fence: &ProcessFence, dir: &Path, depth: u8, found: &mut Cached) -> std::io::Result<bool> {
    let words = ["rev-parse", "--git-common-dir", "--git-dir", "--show-cdup"].map(OsStr::new);
    let Some(out) = query(fence, dir, &words)? else {
        return Ok(false);
    };
    let out = String::from_utf8_lossy(&out);
    let places = rev_parse_places(&out)
        .map(|(common, git_dir, up)| (dir.join(common), dir.join(git_dir), dir.join(up)));
    let Some((common, git_dir, top)) = places.filter(|(common, git_dir, _)| {
        common.join("config").is_file() && git_dir.join("HEAD").is_file()
    }) else {
        push_new(&mut found.risk.tree, "an unreadable git directory");
        return Ok(true);
    };

    for name in ["HEAD", "index"] {
        let path = git_dir.join(name);
        found.watched.push((path.clone(), stamp(&path)));
    }
    for name in ["post-index-change", "post-index-change.exe"] {
        let hook = common.join("hooks").join(name);
        let seen = stamp(&hook);
        if seen.is_some() {
            push_new(&mut found.unlisted, "hooks/post-index-change");
        }
        found.watched.push((hook, seen));
    }
    let tree = work_tree_of(dir);
    let place = Some((git_dir.as_path(), tree.as_deref()));
    for file in [common.join("config"), git_dir.join("config.worktree")] {
        let seen = stamp(&file);
        found.watched.push((file.clone(), seen));
        if seen.is_some() {
            read_config(fence, dir, &file, place, found)?;
        }
    }

    let words = ["ls-files", "--stage", "-z"].map(OsStr::new);
    let listing = query(fence, &top, &words)?.unwrap_or_default();
    for entry in listing.split(|byte| *byte == 0) {
        let Some(path) = gitlink_path(entry) else {
            continue;
        };
        let child = top.join(path);
        let dot = child.join(".git");
        let seen = stamp(&dot);
        found.watched.push((dot, seen));
        if seen.is_none() {
            continue;
        }
        if depth >= SUBMODULE_DEPTH {
            push_new(&mut found.risk.tree, "submodules nested too deeply");
            continue;
        }
        scan(fence, &child, depth + 1, found)?;
    }
    Ok(true)
}

fn gitlink_path(entry: &[u8]) -> Option<PathBuf> {
    if !entry.starts_with(b"160000 ") {
        return None;
    }
    let tab = entry.iter().position(|byte| *byte == b'\t')?;
    let path = std::str::from_utf8(&entry[tab + 1..]).ok()?;
    Some(PathBuf::from(OsString::from(path)))
}

fn push_new(list: &mut Vec<String>, item: &str) {
    if !list.iter().any(|known| known == item) {
        list.push(item.to_owned());
    }
}

fn rev_parse_places(out: &str) -> Option<(&str, &str, &str)> {
    let mut lines = out.strip_suffix('\n').unwrap_or(out).split('\n');
    let (common, git_dir) = (lines.next()?, lines.next()?);
    let up = lines.next().unwrap_or_default();
    lines.next().is_none().then_some((common, git_dir, up))
}

fn work_tree_of(dir: &Path) -> Option<PathBuf> {
    let real = dir.canonicalize().ok()?;
    real.ancestors()
        .find(|up| up.join(".git").exists())
        .map(Path::to_path_buf)
}

type Place<'a> = Option<(&'a Path, Option<&'a Path>)>;

fn read_config(
    fence: &ProcessFence,
    dir: &Path,
    file: &Path,
    place: Place<'_>,
    found: &mut Cached,
) -> std::io::Result<()> {
    let words = [
        OsStr::new("config"),
        OsStr::new("--file"),
        file.as_os_str(),
        OsStr::new("--list"),
        OsStr::new("-z"),
    ];
    match query(fence, dir, &words)? {
        Some(listing) => classify_listing(&listing, place, found),
        None => push_new(&mut found.risk.tree, "an unreadable config file"),
    }
    Ok(())
}

fn classify_listing(listing: &[u8], place: Place<'_>, found: &mut Cached) {
    for record in listing.split(|byte| *byte == 0) {
        if record.is_empty() {
            continue;
        }
        let text = String::from_utf8_lossy(record);
        let (key, value) = text.split_once('\n').unwrap_or((&text, "true"));
        if names_a_promisor(key) {
            found.promisor = true;
        }
        if key == "core.worktree"
            && let Some((git_dir, tree)) = place
        {
            let named = git_dir.join(value).canonicalize().ok();
            if named.is_none() || named.as_deref() != tree {
                push_new(&mut found.risk.tree, key);
            }
            continue;
        }
        match classify(key) {
            Some(Reach::Tree) => push_new(&mut found.risk.tree, key),
            Some(Reach::Network) => push_new(&mut found.risk.network, key),
            None => {}
        }
        if !agent_listed(key, value) {
            push_new(&mut found.unlisted, key);
        }
    }
}

fn names_a_promisor(key: &str) -> bool {
    key == "extensions.partialclone"
        || key.starts_with("remote.")
            && (key.ends_with(".promisor") || key.ends_with(".partialclonefilter"))
}

fn agent_listed(key: &str, value: &str) -> bool {
    let Some((section, rest)) = key.split_once('.') else {
        return false;
    };
    let (middle, name) = match rest.rsplit_once('.') {
        Some((middle, name)) => (Some(middle), name),
        None => (None, rest),
    };
    let boolean = ["", "true", "false", "yes", "no", "on", "off", "0", "1"]
        .iter()
        .any(|word| value.eq_ignore_ascii_case(word));
    match (section, middle, name) {
        (
            "core",
            None,
            "repositoryformatversion"
            | "filemode"
            | "bare"
            | "logallrefupdates"
            | "symlinks"
            | "ignorecase"
            | "autocrlf"
            | "longpaths"
            | "precomposeunicode",
        ) => true,
        ("core", None, "fsmonitor") => ["", "false", "0"].contains(&value),
        ("remote", Some(_), "url") => network_url(value),
        ("remote", Some(_), "fetch") => true,
        ("branch", Some(_), _) | ("user" | "init" | "pull" | "gui", _, _) => true,
        ("push", None, "default") | ("merge", None, "ff") => true,
        ("extensions", None, "worktreeconfig") => true,
        ("rebase", None, _) => boolean,
        ("lfs", middle, _) => !middle.is_some_and(|middle| {
            middle.starts_with("extension") || middle.starts_with("customtransfer")
        }),
        _ => false,
    }
}

fn network_url(url: &str) -> bool {
    if url.contains("::") || url.starts_with('-') {
        return false;
    }
    if let Some((scheme, _)) = url.split_once("://") {
        return ["http", "https", "ssh", "git"].contains(&scheme);
    }
    url.split_once(':')
        .is_some_and(|(host, _)| host.len() > 1 && !host.contains(['/', '\\']))
}

fn classify(key: &str) -> Option<Reach> {
    let (section, rest) = key.split_once('.')?;
    let (middle, name) = match rest.rsplit_once('.') {
        Some((middle, name)) => (Some(middle), name),
        None => (None, rest),
    };
    let section = section.to_ascii_lowercase();
    let name = name.to_ascii_lowercase();
    match (section.as_str(), name.as_str()) {
        ("hook", "command") if middle.is_some() => Some(Reach::Tree),
        ("gc", "recentobjectshook") => Some(Reach::Tree),
        ("core", "gitproxy" | "alternaterefscommand") => Some(Reach::Network),
        ("remote", "uploadpack" | "receivepack" | "proxy" | "vcs") => Some(Reach::Network),
        ("url", "insteadof" | "pushinsteadof")
            if middle.is_some_and(|base| base.starts_with("ext::")) =>
        {
            Some(Reach::Network)
        }
        _ => None,
    }
}
