//! `forge mcp-serve`: the per-lead-turn MCP endpoint spoken over stdio.

use std::process::ExitCode;

use anyhow::Context as _;
use forge_core::SessionId;
use forge_core::browser::{BrowserCall, BrowserError, BrowserReply};
use forge_core::hydra::{HeadCall, HeadReply, McpCap, McpScope};
use forge_core::index::{IndexCall, IndexError, IndexReply};
use forge_core::ipc_browser::BrowserRequest;
use forge_core::surface::engine_permission::{PermissionAsk, PermissionVerdict};
use forge_core::surface::{ActOutcome, DynamicLine, ReadOutcome, SurfaceError, WaitOutcome};
use forge_core::ui_drive::{UiError, UiReply, UiRequest};
use forge_daemon::client::Client;
use forge_mcp::{BoxFuture, ServerConfig, ToolBackend, ToolError};
use forge_paths::DataDir;

/// Run the MCP server until the engine closes stdin. This function never attaches a
/// console and writes only protocol frames to stdout.
pub fn run_mcp_serve(
    data: &DataDir,
    cap: &str,
    scope: McpScope,
    max_wait_s: u32,
) -> anyhow::Result<ExitCode> {
    let cap = McpCap::try_from(cap).context("invalid --cap")?;
    if max_wait_s == 0 {
        anyhow::bail!("--max-wait-s must be at least 1");
    }
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .context("cannot start the async runtime")?;
    runtime.block_on(run_async(data, cap, scope, max_wait_s))?;
    Ok(ExitCode::SUCCESS)
}

async fn run_async(
    data: &DataDir,
    cap: McpCap,
    scope: McpScope,
    max_wait_s: u32,
) -> anyhow::Result<()> {
    let client = Client::connect(data, "forge-mcp")
        .await
        .context("cannot connect to the Forge daemon")?;
    tracing::debug!(
        pid = client.daemon_pid(),
        "mcp server connected to the daemon"
    );
    let backend = DaemonBackend { client, cap, scope };
    let io = tokio::io::join(tokio::io::stdin(), tokio::io::stdout());
    forge_mcp::serve(io, backend, ServerConfig { max_wait_s })
        .await
        .context("mcp stdio failed")?;
    tracing::debug!("mcp server stdin closed");
    Ok(())
}

struct DaemonBackend {
    client: Client,
    cap: McpCap,
    scope: McpScope,
}

impl ToolBackend for DaemonBackend {
    fn scope(&self) -> McpScope {
        self.scope
    }

    fn heads<'a>(&'a self, call: HeadCall) -> BoxFuture<'a, Result<HeadReply, ToolError>> {
        Box::pin(async move {
            self.client
                .heads(Some(self.cap.clone()), None, call)
                .await
                .map_err(|err| ToolError::new(err.to_string()))
        })
    }

    fn index<'a>(
        &'a self,
        call: IndexCall,
    ) -> BoxFuture<'a, Result<Result<IndexReply, IndexError>, ToolError>> {
        Box::pin(async move {
            self.client
                .index_with_cap(Some(self.cap.clone()), call)
                .await
                .map(|response| response.result)
                .map_err(|err| ToolError::new(err.to_string()))
        })
    }

    fn browser<'a>(
        &'a self,
        call: BrowserCall,
    ) -> BoxFuture<'a, Result<Result<BrowserReply, BrowserError>, ToolError>> {
        Box::pin(async move {
            self.client
                .browser(
                    Some(self.cap.clone()),
                    BrowserRequest::AgentCall {
                        call: Box::new(call),
                    },
                )
                .await
                .map_err(|err| ToolError::new(err.to_string()))
                .and_then(|response| match response.result {
                    Ok(forge_core::ipc_browser::BrowserServiceReply::Call { reply }) => {
                        Ok(Ok(reply))
                    }
                    Ok(_) => Err(ToolError::new(
                        "browser service answered an agent call with the wrong reply",
                    )),
                    Err(err) => Ok(Err(err)),
                })
        })
    }

    fn ui<'a>(
        &'a self,
        request: UiRequest,
    ) -> BoxFuture<'a, Result<Result<UiReply, UiError>, ToolError>> {
        Box::pin(async move {
            self.client
                .ui(Some(self.cap.clone()), request)
                .await
                .map_err(|err| ToolError::new(err.to_string()))
        })
    }

    fn act<'a>(
        &'a self,
        action: String,
        input: serde_json::Value,
    ) -> BoxFuture<'a, Result<Result<ActOutcome, SurfaceError>, ToolError>> {
        Box::pin(async move {
            self.client
                .act(Some(self.cap.clone()), &action, input)
                .await
                .map_err(|err| ToolError::new(err.to_string()))
        })
    }

    fn read<'a>(
        &'a self,
        resource: String,
        params: serde_json::Value,
    ) -> BoxFuture<'a, Result<Result<ReadOutcome, SurfaceError>, ToolError>> {
        Box::pin(async move {
            self.client
                .read(Some(self.cap.clone()), &resource, params)
                .await
                .map_err(|err| ToolError::new(err.to_string()))
        })
    }

    fn wait<'a>(
        &'a self,
        topics: Vec<String>,
        session: Option<SessionId>,
        budget_s: u32,
    ) -> BoxFuture<'a, Result<Result<WaitOutcome, SurfaceError>, ToolError>> {
        Box::pin(async move {
            self.client
                .wait(Some(self.cap.clone()), topics, session, budget_s)
                .await
                .map_err(|err| ToolError::new(err.to_string()))
        })
    }

    fn permission<'a>(
        &'a self,
        ask: PermissionAsk,
    ) -> BoxFuture<'a, Result<PermissionVerdict, ToolError>> {
        Box::pin(async move {
            self.client
                .engine_permission(self.cap.clone(), ask)
                .await
                .map_err(|err| ToolError::new(err.to_string()))
        })
    }

    fn find_more<'a>(
        &'a self,
        query: Option<String>,
        feature: Option<String>,
    ) -> BoxFuture<'a, Result<Vec<DynamicLine>, ToolError>> {
        Box::pin(async move {
            self.client
                .find(Some(self.cap.clone()), query, feature)
                .await
                .map_err(|err| ToolError::new(err.to_string()))
        })
    }
}

pub fn parse_tool_groups(raw: &str) -> anyhow::Result<McpScope> {
    McpScope::from_tool_groups(raw).ok_or_else(|| anyhow::anyhow!("invalid --tool-groups {raw:?}"))
}
