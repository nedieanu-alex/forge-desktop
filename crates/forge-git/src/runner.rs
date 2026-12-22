use std::ffi::OsString;
use std::io::Read;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, Instant};

use forge_paths::fence::ProcessFence;

use crate::GitError;
use crate::guard::{SAFE_CONFIG, config_risk};

static NEXT_TEMP: AtomicU64 = AtomicU64::new(0);

pub(crate) const NETWORK_DEADLINE: Duration = Duration::from_secs(60);
const KILL_GRACE: Duration = Duration::from_millis(500);

/// The one process boundary for every git invocation Forge makes.
#[derive(Clone)]
pub(crate) struct GitRunner {
    fence: ProcessFence,
    scratch: PathBuf,
    empty_hooks: PathBuf,
}

impl GitRunner {
    pub(crate) fn new(fence: ProcessFence, scratch: PathBuf) -> Result<Self, GitError> {
        std::fs::create_dir_all(&scratch)?;
        let empty_hooks = scratch.join("empty-hooks");
        std::fs::create_dir_all(&empty_hooks)?;
        Ok(GitRunner {
            fence,
            scratch,
            empty_hooks,
        })
    }

    pub(crate) fn temp_path(&self, purpose: &str) -> PathBuf {
        let n = NEXT_TEMP.fetch_add(1, Ordering::Relaxed);
        self.scratch
            .join(format!("git-{purpose}-{}-{n}", std::process::id()))
    }

    pub(crate) async fn raw(
        &self,
        repo: &Path,
        args: &[OsString],
        index: Option<&Path>,
    ) -> Result<std::process::Output, GitError> {
        self.raw_stdin(repo, args, index, None).await
    }

    pub(crate) async fn raw_stdin(
        &self,
        repo: &Path,
        args: &[OsString],
        index: Option<&Path>,
        input: Option<Vec<u8>>,
    ) -> Result<std::process::Output, GitError> {
        let fence = self.fence.clone();
        let repo = repo.to_path_buf();
        let args: Vec<OsString> = args.to_vec();
        let index = index.map(Path::to_path_buf);
        let shared = self.shared_args();
        tokio::task::spawn_blocking(move || {
            if touches_tree(&args) {
                refuse(&config_risk(&fence, &repo)?.tree)?;
            }
            let mut cmd = fence.command("git");
            cmd.arg("-C")
                .arg(repo)
                .args(shared)
                .args(without_helpers(args));
            cmd.env("GIT_EDITOR", "true");
            cmd.env("GIT_TERMINAL_PROMPT", "0");
            cmd.env("GCM_INTERACTIVE", "never");
            cmd.env("LC_ALL", "C");
            cmd.env("GIT_LITERAL_PATHSPECS", "1");
            cmd.env("GIT_NO_LAZY_FETCH", "1");
            if let Some(index) = index {
                cmd.env("GIT_INDEX_FILE", index);
            }
            if let Some(input) = input {
                cmd.stdin(Stdio::piped())
                    .stdout(Stdio::piped())
                    .stderr(Stdio::piped());
                let mut child = cmd.spawn()?;
                let stdin = child.stdin.take();
                let writer = stdin.map(|mut pipe| {
                    std::thread::spawn(move || {
                        let _ = pipe.write_all(&input);
                    })
                });
                let out = child.wait_with_output()?;
                if let Some(writer) = writer {
                    let _ = writer.join();
                }
                Ok(out)
            } else {
                Ok(cmd.output()?)
            }
        })
        .await
        .map_err(|_| GitError::Join)?
    }

    fn shared_args(&self) -> Vec<OsString> {
        let mut hooks = OsString::from("core.hooksPath=");
        hooks.push(&self.empty_hooks);
        let mut settings: Vec<OsString> = vec![
            "user.name=Forge".into(),
            "user.email=forge@localhost".into(),
            hooks,
        ];
        #[cfg(windows)]
        settings.push("core.longpaths=true".into());
        settings.extend(SAFE_CONFIG.iter().map(OsString::from));
        settings
            .into_iter()
            .flat_map(|setting| [OsString::from("-c"), setting])
            .collect()
    }

    async fn require_safe_remote(&self, repo: &Path) -> Result<(), GitError> {
        let fence = self.fence.clone();
        let repo = repo.to_path_buf();
        tokio::task::spawn_blocking(move || {
            let risk = config_risk(&fence, &repo)?;
            refuse(&[risk.tree, risk.network].concat())
        })
        .await
        .map_err(|_| GitError::Join)?
    }

    pub(crate) async fn network(
        &self,
        repo: &Path,
        args: &[OsString],
        deadline: Duration,
    ) -> Result<std::process::Output, GitError> {
        self.require_safe_remote(repo).await?;
        let mut full: Vec<OsString> = vec!["-C".into(), repo.as_os_str().to_owned()];
        full.extend(self.shared_args());
        full.extend(without_helpers(args.to_vec()));
        let mut spec = self.fence.process_spec("git", full);
        for (name, value) in [
            ("GIT_EDITOR", "true"),
            ("GIT_TERMINAL_PROMPT", "0"),
            ("GCM_INTERACTIVE", "never"),
            ("GIT_LITERAL_PATHSPECS", "1"),
            ("LC_ALL", "C"),
            ("SSH_ASKPASS_REQUIRE", "never"),
        ] {
            spec.env_overrides.push((name.into(), value.into()));
        }
        if std::env::var_os("GIT_SSH_COMMAND").is_none() {
            let configured = self
                .raw(
                    repo,
                    &["config".into(), "--get".into(), "core.sshCommand".into()],
                    None,
                )
                .await?;
            if String::from_utf8_lossy(&configured.stdout)
                .trim()
                .is_empty()
            {
                spec.env_overrides
                    .push(("GIT_SSH_COMMAND".into(), "ssh -o BatchMode=yes".into()));
            }
        }
        match tokio::task::spawn_blocking(move || run_with_deadline(&spec, deadline))
            .await
            .map_err(|_| GitError::Join)?
            .map_err(GitError::Io)?
        {
            Some(out) => Ok(out),
            None => Err(GitError::Network(format!(
                "the remote did not answer within {} seconds",
                deadline.as_secs()
            ))),
        }
    }

    pub(crate) async fn network_ok(
        &self,
        repo: &Path,
        args: &[OsString],
    ) -> Result<std::process::Output, GitError> {
        let out = self.network(repo, args, NETWORK_DEADLINE).await?;
        if out.status.success() {
            return Ok(out);
        }
        Err(git_failure(args, &out))
    }

    pub(crate) async fn ok(
        &self,
        repo: &Path,
        args: &[OsString],
        index: Option<&Path>,
    ) -> Result<std::process::Output, GitError> {
        let out = self.raw(repo, args, index).await?;
        if out.status.success() {
            return Ok(out);
        }
        Err(git_failure(args, &out))
    }

    pub(crate) async fn stdout(
        &self,
        repo: &Path,
        args: &[OsString],
        index: Option<&Path>,
    ) -> Result<String, GitError> {
        let out = self.ok(repo, args, index).await?;
        String::from_utf8(out.stdout)
            .map(|text| text.trim().to_owned())
            .map_err(|_| GitError::NonUtf8Path)
    }
}

fn subcommand(args: &[OsString]) -> Option<usize> {
    let mut at = 0;
    while let Some(arg) = args.get(at) {
        if arg == "-c" {
            at += 2;
        } else if arg.to_string_lossy().starts_with('-') {
            at += 1;
        } else {
            return Some(at);
        }
    }
    None
}

fn touches_tree(args: &[OsString]) -> bool {
    subcommand(args).is_none_or(|at| {
        ![
            "rev-parse",
            "symbolic-ref",
            "check-ref-format",
            "config",
            "init",
        ]
        .iter()
        .any(|safe| args[at] == *safe)
    })
}

fn without_helpers(mut args: Vec<OsString>) -> Vec<OsString> {
    if let Some(at) = subcommand(&args)
        && ["diff", "show", "log"].iter().any(|name| args[at] == *name)
    {
        args.splice(
            at + 1..at + 1,
            ["--no-ext-diff".into(), "--no-textconv".into()],
        );
    }
    args
}

fn refuse(keys: &[String]) -> Result<(), GitError> {
    if keys.is_empty() {
        Ok(())
    } else {
        Err(GitError::UnsafeConfig(keys.join(", ")))
    }
}

pub(crate) fn run_with_deadline(
    spec: &forge_paths::os::ProcessSpec,
    deadline: Duration,
) -> std::io::Result<Option<std::process::Output>> {
    let mut spec = spec.clone();
    spec.stdin = forge_paths::os::StdioMode::Null;
    let mut child = forge_paths::os::spawn_in_process_tree(&spec)?;
    let drain = |pipe: Option<std::fs::File>| {
        std::thread::spawn(move || {
            let mut buf = Vec::new();
            if let Some(mut pipe) = pipe {
                let _ = pipe.read_to_end(&mut buf);
            }
            buf
        })
    };
    let stdout = drain(child.take_stdout());
    let stderr = drain(child.take_stderr());
    let started = Instant::now();
    let exit = loop {
        if let Some(exit) = child.try_wait()? {
            break Some(exit);
        }
        if started.elapsed() >= deadline {
            break None;
        }
        std::thread::sleep(Duration::from_millis(20));
    };
    let Some(exit) = exit else {
        let _ = child.terminate_tree(KILL_GRACE);
        let _ = stdout.join();
        let _ = stderr.join();
        return Ok(None);
    };
    let stdout = stdout.join().unwrap_or_default();
    let stderr = stderr.join().unwrap_or_default();
    Ok(Some(std::process::Output {
        status: exit_status(exit),
        stdout,
        stderr,
    }))
}

#[cfg(windows)]
fn exit_status(exit: forge_paths::os::ProcessExit) -> std::process::ExitStatus {
    use std::os::windows::process::ExitStatusExt;
    std::process::ExitStatus::from_raw(exit.code.unwrap_or(1).cast_unsigned())
}

#[cfg(unix)]
fn exit_status(exit: forge_paths::os::ProcessExit) -> std::process::ExitStatus {
    use std::os::unix::process::ExitStatusExt;
    match exit.signal {
        Some(signal) => std::process::ExitStatus::from_raw(signal),
        None => std::process::ExitStatus::from_raw(exit.code.unwrap_or(1) << 8),
    }
}

pub(crate) fn git_failure(args: &[OsString], out: &std::process::Output) -> GitError {
    GitError::Git {
        args: args
            .first()
            .map(|a| a.to_string_lossy().into_owned())
            .unwrap_or_default(),
        stderr: String::from_utf8_lossy(&out.stderr).trim().to_owned(),
    }
}
