use std::path::Path;
use std::time::Duration;

use forge_core::acp::ConfigOption;
use forge_paths::fence::ProcessFence;

use crate::acp::AcpLaunch;
use crate::acp::client::{
    AcpClient, AcpError, CallError, INITIALIZE_TIMEOUT, Limits, NoHandler, SESSION_TIMEOUT,
    is_auth_error,
};
use crate::acp::wire::{
    self, InitializeParams, InitializeResponse, NewSessionParams, NewSessionResponse,
};

const PROBE_GRACE: Duration = Duration::from_secs(1);

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AgentProbe {
    pub version: Option<String>,
    pub load_session: bool,
    pub auth_methods: Vec<String>,
    pub options: Vec<ConfigOption>,
}

pub async fn probe(
    launch: &AcpLaunch,
    fence: &ProcessFence,
    cwd: &Path,
) -> Result<AgentProbe, AcpError> {
    let mut client = AcpClient::spawn(launch, fence, cwd)?;
    let result = run_probe(&mut client, cwd).await;
    client.finish(PROBE_GRACE).await;
    if let Err(err) = &result {
        tracing::warn!(agent = %launch.agent, %err, "acp probe failed");
    }
    result
}

fn step(step: &'static str, timeout: Duration) -> Limits {
    Limits {
        step,
        step_timeout: Some(timeout),
        idle: None,
        ceiling: None,
    }
}

fn into_acp(err: CallError) -> AcpError {
    match err {
        CallError::Acp(err) => err,
        CallError::Stop(stop) => AcpError::Protocol(format!("probe stopped: {stop:?}")),
    }
}

async fn run_probe(client: &mut AcpClient, cwd: &Path) -> Result<AgentProbe, AcpError> {
    let params = serde_json::to_value(InitializeParams::forge())
        .map_err(|err| AcpError::Protocol(err.to_string()))?;
    let init = client
        .call(
            "initialize",
            params,
            step("initialize", INITIALIZE_TIMEOUT),
            &mut NoHandler,
        )
        .await
        .map_err(into_acp)?;
    let init: InitializeResponse = serde_json::from_value(init)
        .map_err(|err| AcpError::Protocol(format!("initialize reply: {err}")))?;
    let auth_methods: Vec<String> = init
        .auth_methods
        .iter()
        .map(|method| method.label().to_owned())
        .collect();
    let params = serde_json::to_value(NewSessionParams {
        cwd: cwd.to_string_lossy().into_owned(),
        mcp_servers: Vec::new(),
    })
    .map_err(|err| AcpError::Protocol(err.to_string()))?;
    let session = client
        .call(
            "session/new",
            params,
            step("session/new", SESSION_TIMEOUT),
            &mut NoHandler,
        )
        .await
        .map_err(into_acp)
        .map_err(|err| match err {
            AcpError::Rpc { code, message } if is_auth_error(code, &message) => {
                AcpError::NotSignedIn {
                    methods: auth_methods.clone(),
                }
            }
            other => other,
        })?;
    let session: NewSessionResponse = serde_json::from_value(session)
        .map_err(|err| AcpError::Protocol(format!("session/new reply: {err}")))?;
    Ok(AgentProbe {
        version: init.agent_info.and_then(|info| info.version),
        load_session: init.agent_capabilities.load_session,
        auth_methods,
        options: wire::config_options(&session.config_options.unwrap_or_default()),
    })
}
