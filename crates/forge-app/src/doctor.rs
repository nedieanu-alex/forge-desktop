use std::path::Path;
use std::process::ExitCode;
use std::time::Duration;

use anyhow::Context as _;
use forge_core::ipc_health::{DoctorReport, HealthCall, HealthReply, IpcSection};
use forge_daemon::client::{Client, ClientError};
use forge_daemon::doctor::{gather_offline, ipc_endpoint, is_ok, render_text};
use forge_paths::DataDir;
use forge_paths::resolve::{self, DataDirSource};

const IPC_TIMEOUT: Duration = Duration::from_secs(5);

pub fn run_doctor(flag: Option<&Path>, json: bool) -> anyhow::Result<ExitCode> {
    let out = crate::cli::doctor_out();
    run_doctor_to(flag, json, out.as_deref())
}

fn run_doctor_to(flag: Option<&Path>, json: bool, out: Option<&Path>) -> anyhow::Result<ExitCode> {
    let report = build_report(flag)?;
    let text = if json {
        let mut text = serde_json::to_string_pretty(&report)?;
        text.push('\n');
        text
    } else {
        render_text(&report)
    };
    match out {
        Some(path) => std::fs::write(path, text)
            .with_context(|| format!("cannot write the report to {}", path.display()))?,
        None => print!("{text}"),
    }
    Ok(if is_ok(&report) {
        ExitCode::SUCCESS
    } else {
        ExitCode::FAILURE
    })
}

pub fn build_report(flag: Option<&Path>) -> anyhow::Result<DoctorReport> {
    let exe = resolve::exe_dir().context("cannot find the folder of forge.exe")?;
    let default = resolve::default_data_dir().context("cannot find the default data folder")?;
    build_report_with(flag, &exe, &default)
}

fn build_report_with(
    flag: Option<&Path>,
    exe: &Path,
    default: &Path,
) -> anyhow::Result<DoctorReport> {
    let found = resolve::resolve_or_default(flag, exe, default)
        .context("cannot resolve the data folder")?;
    let source = match found.source {
        DataDirSource::Flag => "flag",
        DataDirSource::Pointer => "pointer",
        DataDirSource::Default => "default",
    };
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .context("cannot start the doctor's runtime")?;
    Ok(runtime.block_on(report_for(&found.dir, exe, source)))
}

async fn report_for(data: &DataDir, exe: &Path, source: &str) -> DoctorReport {
    let mut ipc = IpcSection {
        endpoint: ipc_endpoint(data),
        state: "not running".into(),
        pid: None,
        clients: None,
        detail: None,
    };
    match Client::connect(data, "forge-doctor").await {
        Ok(client) => {
            let asked = tokio::time::timeout(IPC_TIMEOUT, async {
                let status = client.status().await?;
                ipc.state = "running".into();
                ipc.pid = Some(status.pid);
                ipc.clients = Some(status.clients);
                client.health(HealthCall::Doctor).await
            })
            .await;
            match asked {
                Ok(Ok(HealthReply::Doctor(mut report))) => {
                    report.paths.source = source.to_owned();
                    return *report;
                }
                Ok(Ok(_)) => ipc.detail = Some("the daemon did not return a report".into()),
                Ok(Err(err)) => {
                    ipc.state = "error".into();
                    ipc.detail = Some(err.to_string());
                }
                Err(_) => {
                    ipc.state = "error".into();
                    ipc.detail = Some(ClientError::Timeout.to_string());
                }
            }
        }
        Err(ClientError::NotRunning) => {}
        Err(err) => {
            ipc.state = "error".into();
            ipc.detail = Some(err.to_string());
        }
    }
    gather_offline(data, exe, source, ipc).await
}
