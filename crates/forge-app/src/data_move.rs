use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::time::{Duration, Instant};

use anyhow::Context as _;
use forge_daemon::InstanceLock;
use forge_daemon::client::{Client, ClientError};
use forge_paths::DataDir;
use forge_paths::relocate::{MOVE_FAILED_FILE, MoveHost, MovePlan, rebase_path, run_move};
use forge_store::{SqliteStore, Store};

const WINDOW_WAIT: Duration = Duration::from_secs(60);
const STOP_WAIT: Duration = Duration::from_secs(15);
pub const DATA_DIR_FLAG_REFUSAL: &str = "Forge was started with --data-dir, which always wins over a move. Close Forge, move the folder by hand and change the argument.";

pub fn start(from: &Path, to: &Path) -> anyhow::Result<()> {
    let exe = std::env::current_exe().context("cannot find forge.exe")?;
    let pid = std::process::id().to_string();
    let args: [&std::ffi::OsStr; 7] = [
        "move-data".as_ref(),
        "--from".as_ref(),
        from.as_os_str(),
        "--to".as_ref(),
        to.as_os_str(),
        "--after".as_ref(),
        pid.as_ref(),
    ];
    forge_paths::os::spawn_background_program(&exe, args).context("cannot start the move")?;
    Ok(())
}

struct RealHost {
    exe: PathBuf,
    data: DataDir,
    lock: Option<InstanceLock>,
}

impl RealHost {
    fn take_lock(&mut self) -> Result<(), String> {
        let deadline = Instant::now() + STOP_WAIT;
        loop {
            match InstanceLock::acquire(&self.data) {
                Ok(lock) => {
                    self.lock = Some(lock);
                    return Ok(());
                }
                Err(err) if Instant::now() >= deadline => return Err(err.to_string()),
                Err(_) => std::thread::sleep(Duration::from_millis(100)),
            }
        }
    }
}

pub fn rebase_settings(db: &Path, old: &Path, new: &Path) -> Result<usize, String> {
    let store = SqliteStore::open(db).map_err(|err| err.to_string())?;
    let mut layers = vec![forge_core::ProjectId(0)];
    for project in store.projects().map_err(|err| err.to_string())? {
        layers.push(project.id);
        if let Some(root) = rebase_path(&project.root, old, new) {
            store
                .move_project(project.id, &root)
                .map_err(|err| err.to_string())?;
        }
    }
    let at_ms = time::OffsetDateTime::now_utc().unix_timestamp() * 1000;
    let mut changed = std::collections::BTreeSet::new();
    for layer in layers {
        for (row_layer, key, value, _) in store.settings_rows(layer).map_err(|e| e.to_string())? {
            let Ok(serde_json::Value::String(text)) = serde_json::from_str(&value) else {
                continue;
            };
            let Some(path) = rebase_path(Path::new(&text), old, new) else {
                continue;
            };
            if !changed.insert((row_layer, key.clone())) {
                continue;
            }
            let json = serde_json::Value::String(path.to_string_lossy().into_owned()).to_string();
            store
                .put_setting(row_layer, &key, Some(&json), None, "move", at_ms)
                .map_err(|err| err.to_string())?
                .map_err(|_| format!("setting {key} changed while moving"))?;
        }
    }
    Ok(changed.len())
}

impl MoveHost for RealHost {
    fn rebase_store(&mut self, old: &Path, new: &DataDir) -> Result<(), String> {
        rebase_settings(&new.db_path(), old, new.root()).map(drop)
    }

    fn stop_daemon(&mut self) -> Result<(), String> {
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .map_err(|err| err.to_string())?;
        runtime.block_on(async {
            let client = match Client::connect(&self.data, "forge-move").await {
                Ok(client) => client,
                Err(ClientError::NotRunning) => return Ok(()),
                Err(err) => return Err(err.to_string()),
            };
            let pid = client.daemon_pid();
            if let Err(err) = client.shutdown().await {
                tracing::debug!("shutdown request: {err}");
            }
            let deadline = tokio::time::Instant::now() + STOP_WAIT;
            while forge_paths::os::process_alive(pid) {
                if tokio::time::Instant::now() >= deadline {
                    return Err("the daemon did not stop in time".to_owned());
                }
                tokio::time::sleep(Duration::from_millis(50)).await;
            }
            Ok(())
        })?;
        self.take_lock()
    }

    fn start_daemon(&mut self) {
        self.lock = None;
        if let Err(err) = forge_paths::os::spawn_background_program(&self.exe, ["daemon"]) {
            tracing::warn!("cannot start the daemon after a move: {err}");
        }
    }

    fn relaunch(&mut self) {
        let none: [&str; 0] = [];
        if let Err(err) = forge_paths::os::spawn_background_program(&self.exe, none) {
            tracing::warn!("cannot reopen Forge after a move: {err}");
        }
    }
}

fn today() -> String {
    time::OffsetDateTime::now_utc().date().to_string()
}

pub fn run(from: &Path, to: &Path, after: u32) -> anyhow::Result<ExitCode> {
    let data = DataDir::from_flag(from).context("invalid --from")?;
    let deadline = Instant::now() + WINDOW_WAIT;
    while forge_paths::os::process_alive(after) {
        if Instant::now() >= deadline {
            let note = format!(
                "Moving the data folder to {} did not start on {}: the Forge window did not close. Nothing was changed.\n",
                to.display(),
                today()
            );
            let _ = std::fs::write(from.join(MOVE_FAILED_FILE), note);
            return Ok(ExitCode::FAILURE);
        }
        std::thread::sleep(Duration::from_millis(100));
    }
    let exe = std::env::current_exe().context("cannot find forge.exe")?;
    let exe_dir = forge_paths::resolve::exe_dir().context("cannot find the folder of forge.exe")?;
    let when = today();
    let mut host = RealHost {
        exe,
        data: data.clone(),
        lock: None,
    };
    let plan = MovePlan {
        from: &data,
        to,
        exe_dir: &exe_dir,
        when: &when,
    };
    match run_move(&plan, &mut host, &mut |a, b| std::fs::copy(a, b)) {
        Ok(_) => Ok(ExitCode::SUCCESS),
        Err(err) => {
            tracing::warn!("the data folder move failed: {err}");
            Ok(ExitCode::FAILURE)
        }
    }
}
