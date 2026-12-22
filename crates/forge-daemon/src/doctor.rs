use std::fmt::Write as _;
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::time::{Duration, Instant};

use forge_core::acp::AgentState;
use forge_core::engine::EngineKind;
use forge_core::ipc::{EngineInfo, PROTOCOL_VERSION};
use forge_core::ipc_health::{
    CrashSummary, DOCTOR_REPORT_VERSION, DoctorReport, EngineCheck, EngineState, ForgeSection,
    HealthReply, IpcSection, PathsSection, Problem, RemoteCheck, StoreSection, ToolCheck,
    UpdateStatus, VaultCheck, VaultState, WebCheck,
};
use forge_core::ipc_remote::Listening;
use forge_core::surface::health::{DOCTOR_CAP_BYTES, size};
use forge_core::surface::plugins::redact_secrets;
use forge_paths::DataDir;
use forge_paths::install_map::InstallMap;
use forge_paths::resolve;
use forge_store::SqliteStore;
use forge_store::migrate::{MIGRATIONS, latest_version};

use crate::crash_view;
use crate::server::Shared;

pub const WALK_MAX_ENTRIES: usize = 20_000;
pub const WALK_BUDGET: Duration = Duration::from_millis(300);
const WALK_CACHE: Duration = Duration::from_secs(30);
const LOW_DISK_BYTES: u64 = 1024 * 1024 * 1024;
const CHROME_NOTE: &str = "not used";
const PROBLEM_CHARS: usize = 200;

#[derive(Debug, Clone, Default)]
pub struct Home(Option<String>);

impl Home {
    pub fn current() -> Self {
        Home(forge_paths::os::home_dir().map(|dir| dir.display().to_string()))
    }

    pub fn of(dir: &str) -> Self {
        Home(Some(dir.to_owned()))
    }

    pub fn short(&self, text: &str) -> String {
        let Some(home) = self.0.as_deref().filter(|home| !home.is_empty()) else {
            return text.to_owned();
        };
        let mut out = replace_ci(text, home);
        for variant in [home.replace('\\', "/"), home.replace('/', "\\")] {
            if variant != home {
                out = replace_ci(&out, &variant);
            }
        }
        out
    }

    fn path(&self, path: &Path) -> String {
        self.short(&path.display().to_string())
    }

    fn text(&self, text: &str) -> String {
        redact_secrets(&self.short(text))
    }
}

fn replace_ci(text: &str, needle: &str) -> String {
    let (lower, needle_lower) = (text.to_ascii_lowercase(), needle.to_ascii_lowercase());
    let mut out = String::with_capacity(text.len());
    let mut at = 0;
    while let Some(found) = lower.get(at..).and_then(|rest| rest.find(&needle_lower)) {
        let start = at + found;
        let end = start + needle_lower.len();
        let boundary = text
            .get(end..)
            .and_then(|rest| rest.chars().next())
            .is_none_or(|c| matches!(c, '\\' | '/') || !c.is_alphanumeric());
        if boundary {
            out.push_str(text.get(at..start).unwrap_or_default());
            out.push('~');
        } else {
            out.push_str(text.get(at..end).unwrap_or_default());
        }
        at = end;
    }
    out.push_str(text.get(at..).unwrap_or_default());
    out
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Sizes {
    pub data: u64,
    pub logs: u64,
    pub tmp: u64,
    pub capped: bool,
}

pub fn walk_sizes(root: &Path, max_entries: usize, budget: Duration) -> Sizes {
    let started = Instant::now();
    let mut sizes = Sizes::default();
    let mut seen = 0usize;
    let mut stack = vec![(root.to_path_buf(), String::new())];
    while let Some((dir, top)) = stack.pop() {
        let Ok(entries) = std::fs::read_dir(&dir) else {
            continue;
        };
        for entry in entries.filter_map(Result::ok) {
            seen += 1;
            if seen > max_entries || started.elapsed() > budget {
                sizes.capped = true;
                return sizes;
            }
            let Ok(kind) = entry.file_type() else {
                continue;
            };
            let name = entry.file_name().to_string_lossy().into_owned();
            let top = if top.is_empty() { name } else { top.clone() };
            if kind.is_dir() {
                stack.push((entry.path(), top));
            } else if kind.is_file() {
                let bytes = entry.metadata().map_or(0, |meta| meta.len());
                sizes.data = sizes.data.saturating_add(bytes);
                match top.as_str() {
                    "logs" => sizes.logs = sizes.logs.saturating_add(bytes),
                    "tmp" => sizes.tmp = sizes.tmp.saturating_add(bytes),
                    _ => {}
                }
            }
        }
    }
    sizes
}

type SizeCache = Mutex<Option<(Instant, PathBuf, Sizes)>>;

fn cached_sizes(root: &Path) -> Sizes {
    static CACHE: SizeCache = Mutex::new(None);
    let mut cache = CACHE
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    if let Some((at, path, sizes)) = cache.as_ref()
        && path == root
        && at.elapsed() < WALK_CACHE
    {
        return *sizes;
    }
    let sizes = walk_sizes(root, WALK_MAX_ENTRIES, WALK_BUDGET);
    *cache = Some((Instant::now(), root.to_path_buf(), sizes));
    sizes
}

fn source_of(data: &DataDir, exe_dir: &Path) -> &'static str {
    let root = data.root();
    if resolve::read_pointer(exe_dir)
        .ok()
        .flatten()
        .is_some_and(|dir| dir == root)
    {
        "pointer"
    } else if resolve::default_data_dir().is_ok_and(|dir| dir == root) {
        "default"
    } else {
        "flag"
    }
}

fn vault_check(data: &DataDir) -> VaultCheck {
    let dir = data.vault_path();
    let empty = std::fs::read_dir(&dir).is_ok_and(|mut entries| entries.next().is_none());
    if !dir.is_dir() || empty {
        return VaultCheck {
            state: VaultState::Absent,
            entries: 0,
        };
    }
    match forge_vault::Vault::open(&dir) {
        Ok(vault) => VaultCheck {
            state: VaultState::Opens,
            entries: u32::try_from(vault.list().len()).unwrap_or(u32::MAX),
        },
        Err(_) => VaultCheck {
            state: VaultState::Unreadable,
            entries: 0,
        },
    }
}

type StoreCache = Mutex<Option<(Instant, PathBuf, StoreSection)>>;

fn cached_store_check(data: &DataDir) -> StoreSection {
    static CACHE: StoreCache = Mutex::new(None);
    let db = data.db_path();
    let mut cache = CACHE
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    if let Some((at, path, section)) = cache.as_ref()
        && *path == db
        && at.elapsed() < WALK_CACHE
    {
        return section.clone();
    }
    let section = store_check(data);
    *cache = Some((Instant::now(), db, section.clone()));
    section
}

fn store_check(data: &DataDir) -> StoreSection {
    match SqliteStore::inspect(&data.db_path()) {
        Ok(health) => StoreSection {
            exists: health.exists,
            schema_version: health.schema_version,
            supported: health.supported,
            journal_mode: health.journal_mode,
            quick_check_ok: health.quick_check_ok,
            error: None,
        },
        Err(err) => StoreSection {
            exists: data.db_path().is_file(),
            schema_version: 0,
            supported: latest_version(MIGRATIONS),
            journal_mode: String::new(),
            quick_check_ok: false,
            error: Some(err.to_string()),
        },
    }
}

fn pinned_tools() -> Vec<(String, String, bool)> {
    let mut pins = vec![(
        "codegraph".to_owned(),
        forge_index::pins::CODEGRAPH_VERSION.to_owned(),
        forge_index::pins::current_pin().is_some_and(|pin| pin.sha256.len() == 64),
    )];
    for entry in crate::mcp_catalog::entries() {
        if let crate::mcp_catalog::Install::Archive { archive, .. } = entry.install {
            pins.push((
                archive.name.clone(),
                archive.version.clone(),
                archive.is_installable(),
            ));
        }
    }
    pins
}

fn tools_check(data: &DataDir, home: &Home) -> Vec<ToolCheck> {
    let installed = InstallMap::open(data)
        .map(|map| map.list().to_vec())
        .unwrap_or_default();
    let mut rows: Vec<ToolCheck> = Vec::new();
    for (name, version, sha_pinned) in pinned_tools() {
        let found = installed.iter().find(|record| record.name == name);
        rows.push(ToolCheck {
            installed: found.and_then(|record| record.version.clone()),
            path: found.map(|record| home.path(&record.path)),
            name,
            pinned: Some(version),
            sha_pinned,
        });
    }
    for record in &installed {
        if !rows.iter().any(|row| row.name == record.name) {
            rows.push(ToolCheck {
                name: record.name.clone(),
                installed: record.version.clone(),
                pinned: None,
                sha_pinned: false,
                path: Some(home.path(&record.path)),
            });
        }
    }
    rows.retain(|row| row.installed.is_some() || row.path.is_some() || row.pinned.is_some());
    rows
}

struct Disk {
    store: StoreSection,
    vault: VaultCheck,
    tools: Vec<ToolCheck>,
    crashes: CrashSummary,
    sizes: Sizes,
    free_data: Option<u64>,
    free_install: Option<u64>,
    installed: bool,
}

fn read_disk(data: &DataDir, exe_dir: &Path, home: &Home) -> Disk {
    let location = forge_paths::os::forge_install_location();
    Disk {
        store: cached_store_check(data),
        vault: vault_check(data),
        tools: tools_check(data, home),
        crashes: crash_view::summary(&data.crashes_path()),
        sizes: cached_sizes(data.root()),
        free_data: forge_paths::os::available_space(data.root()).ok(),
        free_install: forge_paths::os::available_space(exe_dir).ok(),
        installed: location.is_some_and(|dir| same_folder(&dir, exe_dir)),
    }
}

fn same_folder(a: &Path, b: &Path) -> bool {
    let norm = |path: &Path| {
        path.display()
            .to_string()
            .replace('\\', "/")
            .trim_end_matches('/')
            .to_ascii_lowercase()
    };
    norm(a) == norm(b)
}

fn engine_check(info: &EngineInfo, home: &Home) -> EngineCheck {
    let (kind, state) = match &info.acp {
        Some(acp) => {
            let state = match &acp.state {
                AgentState::Unread => EngineState::Unknown,
                AgentState::Ready => EngineState::Ready,
                AgentState::NotInstalled { .. } => EngineState::NotInstalled,
                AgentState::NotSignedIn { .. } => EngineState::NotSignedIn,
                AgentState::Failed { .. } => EngineState::Failed,
            };
            (acp.agent.as_str().to_owned(), state)
        }
        None => (
            engine_name(info.kind),
            if info.installed {
                EngineState::Ready
            } else {
                EngineState::NotInstalled
            },
        ),
    };
    let program = Path::new(&info.command).file_name().map_or_else(
        || info.command.clone(),
        |name| name.to_string_lossy().into(),
    );
    EngineCheck {
        kind: home.text(&kind),
        command: home.text(&program),
        installed: info.installed,
        version: info.version.as_deref().map(|v| home.text(v)),
        state,
    }
}

fn engine_name(kind: EngineKind) -> String {
    serde_json::to_value(kind)
        .ok()
        .and_then(|value| value.as_str().map(str::to_owned))
        .unwrap_or_default()
}

struct Live {
    ipc: IpcSection,
    engines: Option<Vec<EngineCheck>>,
    remote: Option<RemoteCheck>,
    updates: UpdateStatus,
    source: String,
}

async fn remote_check(shared: &Shared) -> Option<RemoteCheck> {
    let status = crate::remote_wire::status(shared).await.ok()?;
    let mode = serde_json::to_value(status.mode)
        .ok()
        .and_then(|value| value.as_str().map(str::to_owned))?;
    Some(RemoteCheck {
        mode,
        listening: matches!(status.listening, Listening::On { .. }),
        phones: u8::try_from(status.devices.len()).unwrap_or(u8::MAX),
    })
}

fn idle_updates(exe_dir: &Path) -> UpdateStatus {
    UpdateStatus {
        switch_on: false,
        current: env!("CARGO_PKG_VERSION").to_owned(),
        install_dir: exe_dir.to_path_buf(),
        last_check_ms: None,
        result: forge_core::ipc_health::CheckResult::Never,
        checking: false,
    }
}

pub(crate) async fn gather(shared: &Shared) -> Result<DoctorReport, Box<HealthReply>> {
    let exe_dir = resolve::exe_dir().unwrap_or_default();
    let home = Home::current();
    let engines = shared
        .turns
        .engines()
        .await
        .iter()
        .map(|info| engine_check(info, &home))
        .collect();
    let live = Live {
        ipc: IpcSection {
            endpoint: ipc_endpoint(&shared.data),
            state: "running".to_owned(),
            pid: Some(std::process::id()),
            clients: Some(shared.client_count()),
            detail: None,
        },
        engines: Some(engines),
        remote: remote_check(shared).await,
        updates: crate::updates::status(shared).await?,
        source: source_of(&shared.data, &exe_dir).to_owned(),
    };
    Ok(assemble(&shared.data, &exe_dir, live).await)
}

pub async fn gather_offline(
    data: &DataDir,
    exe_dir: &Path,
    source: &str,
    ipc: IpcSection,
) -> DoctorReport {
    let live = Live {
        ipc,
        engines: None,
        remote: None,
        updates: idle_updates(exe_dir),
        source: source.to_owned(),
    };
    assemble(data, exe_dir, live).await
}

pub fn ipc_endpoint(data: &DataDir) -> String {
    match data.ipc_endpoint() {
        Ok(forge_paths::IpcEndpoint::Pipe(name)) => name,
        Ok(forge_paths::IpcEndpoint::Socket(path)) => path.display().to_string(),
        Err(_) => String::new(),
    }
}

async fn assemble(data: &DataDir, exe_dir: &Path, live: Live) -> DoctorReport {
    let home = Home::current();
    let (data_owned, exe_owned, home_owned) = (data.clone(), exe_dir.to_path_buf(), home.clone());
    let disk = tokio::task::spawn_blocking(move || read_disk(&data_owned, &exe_owned, &home_owned))
        .await
        .unwrap_or_else(|_| Disk {
            store: StoreSection {
                exists: false,
                schema_version: 0,
                supported: latest_version(MIGRATIONS),
                journal_mode: String::new(),
                quick_check_ok: false,
                error: Some("the health check could not run".to_owned()),
            },
            vault: VaultCheck {
                state: VaultState::Absent,
                entries: 0,
            },
            tools: Vec::new(),
            crashes: CrashSummary {
                count: 0,
                newest: None,
                closed_unexpectedly: false,
                unseen: false,
            },
            sizes: Sizes::default(),
            free_data: None,
            free_install: None,
            installed: false,
        });
    let mut report = DoctorReport {
        report: DOCTOR_REPORT_VERSION,
        forge: ForgeSection {
            version: env!("CARGO_PKG_VERSION").to_owned(),
            build: crate::own_build_identity(),
            protocol: PROTOCOL_VERSION,
            schema: latest_version(MIGRATIONS),
            os: std::env::consts::OS.to_owned(),
            arch: std::env::consts::ARCH.to_owned(),
            dev_ui_drive: cfg!(feature = "dev-ui-drive"),
        },
        paths: PathsSection {
            data_dir: home.path(data.root()),
            source: live.source,
            exe_dir: home.path(exe_dir),
            pointer_file: home.path(&exe_dir.join(resolve::POINTER_FILE_NAME)),
            on_system_drive: resolve::is_on_system_drive(data.root()),
            db: home.path(&data.db_path()),
            install_dir: home.path(exe_dir),
            installed: disk.installed,
            free_data_bytes: disk.free_data,
            free_install_bytes: disk.free_install,
            data_bytes: disk.sizes.data,
            logs_bytes: disk.sizes.logs,
            tmp_bytes: disk.sizes.tmp,
            walk_capped: disk.sizes.capped,
        },
        ipc: live.ipc,
        store: disk.store,
        engines: live.engines,
        vault: disk.vault,
        tools: disk.tools,
        web: WebCheck {
            webview: forge_paths::os::webview2_version(),
            chrome: CHROME_NOTE.to_owned(),
        },
        remote: live.remote,
        updates: live.updates,
        crashes: disk.crashes,
        problems: Vec::new(),
    };
    scrub(&mut report, &home);
    report.problems = problems_of(&report);
    report
}

fn scrub(report: &mut DoctorReport, home: &Home) {
    report.updates.install_dir = PathBuf::from(home.path(&report.updates.install_dir));
    report.ipc.endpoint = home.short(&report.ipc.endpoint);
    report.ipc.detail = report.ipc.detail.take().map(|detail| home.text(&detail));
    report.store.error = report.store.error.take().map(|error| home.text(&error));
    if let Some(row) = report.crashes.newest.as_mut() {
        row.first_line = home.text(&row.first_line);
    }
    if let forge_core::ipc_health::CheckResult::Failed { why } = &mut report.updates.result {
        *why = home.text(why);
    }
}

pub fn problems_of(report: &DoctorReport) -> Vec<Problem> {
    let mut out = Vec::new();
    let mut add = |section: &str, text: String, next: &str| {
        out.push(Problem {
            section: section.to_owned(),
            text: redact_secrets(&text).chars().take(PROBLEM_CHARS).collect(),
            next: next.to_owned(),
        });
    };
    match report.ipc.state.as_str() {
        "running" => {}
        "not running" => add(
            "ipc",
            "the Forge daemon is not running".to_owned(),
            "start Forge, or run `forge ping --spawn`",
        ),
        _ => add(
            "ipc",
            format!(
                "the daemon did not answer: {}",
                report.ipc.detail.as_deref().unwrap_or("unknown error")
            ),
            "close other Forge windows and run `forge daemon --stop`, then start Forge again",
        ),
    }
    let store = &report.store;
    if let Some(error) = &store.error {
        add(
            "store",
            format!("the database could not be checked: {error}"),
            "run `forge doctor` again; if it repeats, keep the data folder and ask for help",
        );
    } else if store.exists && !store.quick_check_ok {
        add(
            "store",
            "the database failed its quick check".to_owned(),
            "stop Forge and copy the data folder before doing anything else",
        );
    } else if store.exists && store.schema_version != store.supported {
        add(
            "store",
            format!(
                "the database is on schema {} but this Forge supports {}",
                store.schema_version, store.supported
            ),
            "start the newest Forge to migrate it",
        );
    }
    for engine in report.engines.iter().flatten() {
        match engine.state {
            EngineState::NotSignedIn => add(
                "engines",
                format!("{} is not signed in", engine.kind),
                &format!("sign in to {} in a terminal", engine.command),
            ),
            EngineState::Failed => add(
                "engines",
                format!("{} failed its last check", engine.kind),
                "open Settings › Engines and read the engine's row",
            ),
            EngineState::Ready | EngineState::NotInstalled | EngineState::Unknown => {}
        }
    }
    if report.vault.state == VaultState::Unreadable {
        add(
            "vault",
            "the Vault could not be read".to_owned(),
            "check Settings › Vault; the vault files in the data folder are untouched",
        );
    }
    for tool in &report.tools {
        if let (Some(installed), Some(pinned)) = (&tool.installed, &tool.pinned)
            && installed != pinned
        {
            add(
                "tools",
                format!(
                    "{} {installed} is installed but Forge pins {pinned}",
                    tool.name
                ),
                "reinstall it from Settings › Tools",
            );
        }
    }
    if report.web.webview.is_none() && cfg!(windows) {
        add(
            "web",
            "no WebView2 runtime was found".to_owned(),
            "install the Evergreen WebView2 runtime from Microsoft",
        );
    }
    if let Some(free) = report.paths.free_data_bytes
        && free < LOW_DISK_BYTES
    {
        add(
            "paths",
            format!("only {} free where the data folder is", size(free)),
            "free some space, or move the data folder in Settings › Storage",
        );
    }
    if report.crashes.closed_unexpectedly {
        add(
            "crashes",
            "Forge closed unexpectedly last time".to_owned(),
            "read `crash.reports`, or open Settings › Updates",
        );
    }
    out
}

pub fn is_ok(report: &DoctorReport) -> bool {
    report.problems.is_empty()
}

pub fn render_text(report: &DoctorReport) -> String {
    let yes_no = |flag: bool| if flag { "yes" } else { "no" };
    let mut body = String::new();
    for problem in &report.problems {
        let _ = writeln!(
            body,
            "! {} · {} · next: {}",
            problem.section, problem.text, problem.next
        );
    }
    let forge = &report.forge;
    let _ = writeln!(body, "forge");
    let _ = writeln!(body, "  version       {}", forge.version);
    if let Some(build) = &forge.build {
        let _ = writeln!(body, "  build         {build}");
    }
    let _ = writeln!(
        body,
        "  protocol      {} · schema {} · {} {}",
        forge.protocol, forge.schema, forge.os, forge.arch
    );
    if forge.dev_ui_drive {
        let _ = writeln!(body, "  dev-ui-drive  ON (not for release builds)");
    }
    let paths = &report.paths;
    let _ = writeln!(body, "paths");
    let _ = writeln!(
        body,
        "  data folder   {} ({})",
        paths.data_dir, paths.source
    );
    let _ = writeln!(body, "  on C:         {}", yes_no(paths.on_system_drive));
    let _ = writeln!(body, "  exe folder    {}", paths.exe_dir);
    let _ = writeln!(body, "  pointer file  {}", paths.pointer_file);
    let _ = writeln!(body, "  database      {}", paths.db);
    let _ = writeln!(
        body,
        "  installed     {} ({})",
        yes_no(paths.installed),
        paths.install_dir
    );
    let free = |bytes: Option<u64>| bytes.map_or_else(|| "unknown".to_owned(), size);
    let _ = writeln!(
        body,
        "  free space    data {} · install {}",
        free(paths.free_data_bytes),
        free(paths.free_install_bytes)
    );
    let _ = writeln!(
        body,
        "  sizes         data {}{} · logs {} · tmp {}",
        size(paths.data_bytes),
        if paths.walk_capped { "+" } else { "" },
        size(paths.logs_bytes),
        size(paths.tmp_bytes)
    );
    let ipc = &report.ipc;
    let _ = writeln!(body, "ipc");
    let _ = writeln!(body, "  endpoint      {}", ipc.endpoint);
    let _ = writeln!(body, "  daemon        {}", ipc.state);
    if let Some(pid) = ipc.pid {
        let _ = writeln!(body, "  daemon pid    {pid}");
    }
    if let Some(clients) = ipc.clients {
        let _ = writeln!(body, "  clients       {clients}");
    }
    if let Some(detail) = &ipc.detail {
        let _ = writeln!(body, "  detail        {detail}");
    }
    let store = &report.store;
    let _ = writeln!(body, "store");
    let _ = writeln!(body, "  file exists   {}", yes_no(store.exists));
    let _ = writeln!(
        body,
        "  schema        {} (supported {})",
        store.schema_version, store.supported
    );
    let _ = writeln!(body, "  journal mode  {}", store.journal_mode);
    let _ = writeln!(body, "  quick check   {}", yes_no(store.quick_check_ok));
    if let Some(error) = &store.error {
        let _ = writeln!(body, "  error         {error}");
    }
    let _ = writeln!(body, "engines");
    match &report.engines {
        None => {
            let _ = writeln!(body, "  daemon not running");
        }
        Some(engines) => {
            for engine in engines {
                let _ = writeln!(
                    body,
                    "  {} {} {}",
                    engine.kind,
                    engine.version.as_deref().unwrap_or(""),
                    engine.state.as_str()
                );
            }
        }
    }
    let _ = writeln!(
        body,
        "vault         {} · {} entries",
        report.vault.state.as_str(),
        report.vault.entries
    );
    let _ = writeln!(body, "tools");
    for tool in &report.tools {
        let _ = writeln!(
            body,
            "  {} {} (pinned {})",
            tool.name,
            tool.installed.as_deref().unwrap_or("not installed"),
            tool.pinned.as_deref().unwrap_or("no pin")
        );
    }
    let _ = writeln!(
        body,
        "web           {} · chrome {}",
        report.web.webview.as_deref().map_or_else(
            || "no web view found".to_owned(),
            |v| format!("web view {v}")
        ),
        report.web.chrome
    );
    match &report.remote {
        None => {
            let _ = writeln!(body, "remote        daemon not running");
        }
        Some(remote) => {
            let _ = writeln!(
                body,
                "remote        {} · {} · {} phones",
                remote.mode,
                if remote.listening {
                    "listening"
                } else {
                    "not listening"
                },
                remote.phones
            );
        }
    }
    let _ = writeln!(
        body,
        "updates       {}",
        forge_core::surface::health::updates_line(
            &UpdateStatus {
                result: strip_notes(&report.updates.result),
                ..report.updates.clone()
            },
            forge_core::now_ms()
        )
    );
    let crashes = &report.crashes;
    let _ = writeln!(
        body,
        "crashes       {}{}",
        crashes.count,
        if crashes.closed_unexpectedly {
            " · closed unexpectedly last time"
        } else {
            ""
        }
    );
    let result = format!(
        "result: {}\n",
        if is_ok(report) { "ok" } else { "problems" }
    );
    let room = DOCTOR_CAP_BYTES.saturating_sub(result.len() + 1);
    if body.len() > room {
        let mut end = room;
        while !body.is_char_boundary(end) {
            end -= 1;
        }
        body.truncate(end);
        body.push('\n');
    }
    body + &result
}

fn strip_notes(
    result: &forge_core::ipc_health::CheckResult,
) -> forge_core::ipc_health::CheckResult {
    use forge_core::ipc_health::CheckResult;
    match result {
        CheckResult::Available {
            version,
            page,
            published_ms,
            ..
        } => CheckResult::Available {
            version: version.clone(),
            name: String::new(),
            notes: String::new(),
            page: page.clone(),
            published_ms: *published_ms,
        },
        other => other.clone(),
    }
}
