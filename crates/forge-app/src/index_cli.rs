//! `forge index`: a console client for the daemon-owned local code index.

use std::path::Path;
use std::process::ExitCode;
use std::time::{Duration, Instant};

use anyhow::Context as _;
use forge_core::ProjectId;
use forge_core::index::{IndexCall, IndexPhase, IndexReply};
use forge_daemon::client::Client;
use forge_paths::DataDir;

use crate::cli::IndexCommand;

const SETTLE_LIMIT: Duration = Duration::from_secs(600);

/// Run one index command against the daemon. The caller attaches the parent console first.
pub fn run_index(data: &DataDir, command: &IndexCommand) -> anyhow::Result<ExitCode> {
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .context("cannot start the async runtime")?;
    runtime.block_on(run_async(data, command))
}

async fn run_async(data: &DataDir, command: &IndexCommand) -> anyhow::Result<ExitCode> {
    let client = Client::connect(data, "forge-index-cli")
        .await
        .context("cannot connect to the Forge daemon")?;
    match command {
        IndexCommand::Status { root } => {
            if let Some(root) = root {
                open_and_wait(&client, root).await?;
            }
            print_reply(client.index(IndexCall::Status).await?.result)
        }
        IndexCommand::Install {
            dest,
            confirm_system_drive,
        } => {
            let planned = client
                .index(IndexCall::InstallPlan { dest: dest.clone() })
                .await?
                .result
                .map_err(|err| anyhow::anyhow!(err.to_string()))?;
            let IndexReply::Plan { plan } = planned else {
                anyhow::bail!("the daemon answered InstallPlan with the wrong reply");
            };
            println!("{}", serde_json::to_string_pretty(&plan)?);
            print_reply(
                client
                    .index(IndexCall::Install {
                        dest: dest.clone(),
                        version: plan.version,
                        c_confirmed: *confirm_system_drive,
                    })
                    .await?
                    .result,
            )
        }
        IndexCommand::Sync { project, root } => {
            let project = match (project, root) {
                (_, Some(root)) => open_and_wait(&client, root).await?,
                (Some(id), None) => ProjectId(*id),
                (None, None) => anyhow::bail!("name the project with --project or --root"),
            };
            let synced = client
                .index(IndexCall::Refresh {
                    project,
                    full: false,
                })
                .await?
                .result;
            if root.is_none() || synced.is_err() {
                return print_reply(synced);
            }
            wait_settled(&client, project).await?;
            print_reply(client.index(IndexCall::Status).await?.result)
        }
        IndexCommand::Explore { query, root } => {
            let project = match root {
                Some(root) => Some(open_and_wait(&client, root).await?),
                None => None,
            };
            let query = forge_core::index::ExploreQuery::new(query.clone())
                .map_err(|err| anyhow::anyhow!(err.to_string()))?;
            print_reply(
                client
                    .index(IndexCall::Explore { query, project })
                    .await?
                    .result,
            )
        }
    }
}

async fn open_and_wait(client: &Client, root: &Path) -> anyhow::Result<ProjectId> {
    let root = std::path::absolute(root).context("the project folder path is not valid")?;
    let (project, _) = client
        .open_project(root)
        .await
        .context("cannot open the project")?;
    wait_settled(client, project.id).await?;
    Ok(project.id)
}

async fn wait_settled(client: &Client, project: ProjectId) -> anyhow::Result<()> {
    let deadline = Instant::now() + SETTLE_LIMIT;
    loop {
        let reply = client.index(IndexCall::Status).await?.result;
        let Ok(IndexReply::View { view }) = reply else {
            anyhow::bail!("the daemon did not report the index status");
        };
        let busy = view
            .projects
            .iter()
            .find(|(id, _)| *id == project)
            .is_none_or(|(_, phase)| {
                matches!(
                    phase,
                    IndexPhase::Queued | IndexPhase::Building { .. } | IndexPhase::Syncing { .. }
                )
            });
        if !busy {
            return Ok(());
        }
        if Instant::now() >= deadline {
            anyhow::bail!("the index is still being built; run the command again later");
        }
        tokio::time::sleep(Duration::from_millis(200)).await;
    }
}

fn print_reply(
    result: Result<IndexReply, forge_core::index::IndexError>,
) -> anyhow::Result<ExitCode> {
    match result {
        Ok(reply) => {
            println!("{}", serde_json::to_string_pretty(&reply)?);
            Ok(ExitCode::SUCCESS)
        }
        Err(err) => {
            eprintln!("{err}");
            Ok(ExitCode::FAILURE)
        }
    }
}
