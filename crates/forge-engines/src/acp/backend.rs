use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant};

use forge_core::acp::{AgentId, ConfigOption};
use forge_core::agent::AgentMode;
use forge_core::engine::{
    EngineErrorKind, EngineEvent, EngineKind, EngineSessionId, PlanUsage, ResumeToken, TimeoutKind,
    TokenUsage, ToolSummary, TurnEnd,
};
use forge_paths::fence::ProcessFence;
use serde_json::{Value, json};

use crate::acp::AcpLaunch;
use crate::acp::client::{
    AcpClient, AcpError, CallError, Handler, INITIALIZE_TIMEOUT, Limits, Outbox, SESSION_TIMEOUT,
    SET_OPTION_TIMEOUT, Stop, code_suffix, is_auth_error, tail_suffix,
};
use crate::acp::policy::{
    Bounds, PermissionChoice, PermissionDecision, PermissionRequest, decide_permission,
    is_bypass_like, mode_option, read_only_mode,
};
use crate::acp::wire::{
    self, CancelParams, ConfigOptionsResponse, InitializeParams, InitializeResponse,
    LoadSessionParams, McpServerStdio, NewSessionParams, NewSessionResponse, PromptParams,
    PromptResponse, ReadTextFileParams, RequestPermissionParams, SessionNotification,
    SessionUpdate, SetConfigOptionParams, TextBlock, ToolCall, ToolCallUpdate, WriteTextFileParams,
};
use crate::backend::{
    BoxFuture, Capabilities, EngineBackend, McpAttach, TimeoutPolicy, Turn, TurnControl, TurnMode,
    TurnPhase, TurnRequest,
};
use crate::error::EngineError;

pub type OptionsSink = Arc<dyn Fn(&AgentId, &[ConfigOption]) + Send + Sync>;

const EVENT_CAPACITY: usize = 1024;
const MAX_READ_BYTES: u64 = 4 * 1024 * 1024;
const EXIT_AFTER_REPLY: Duration = Duration::from_millis(500);

pub struct AcpBackend {
    launch: AcpLaunch,
    fence: ProcessFence,
    root: PathBuf,
    sink: OptionsSink,
}

pub fn acp_capabilities() -> Capabilities {
    Capabilities {
        streaming_text: true,
        thinking: true,
        tool_calls: true,
        usage: true,
        exact_cost: false,
        resume: true,
        plan_usage: false,
        effort: true,
    }
}

impl AcpBackend {
    pub fn new(launch: AcpLaunch, fence: ProcessFence, root: PathBuf, sink: OptionsSink) -> Self {
        AcpBackend {
            launch,
            fence,
            root,
            sink,
        }
    }

    pub fn launch(&self) -> &AcpLaunch {
        &self.launch
    }
}

impl EngineBackend for AcpBackend {
    fn kind(&self) -> EngineKind {
        EngineKind::Acp
    }

    fn capabilities(&self) -> Capabilities {
        acp_capabilities()
    }

    fn start_turn<'a>(&'a self, req: TurnRequest) -> BoxFuture<'a, Result<Turn, EngineError>> {
        Box::pin(async move { self.start(req) })
    }

    fn read_plan_usage<'a>(&'a self) -> BoxFuture<'a, Result<Option<PlanUsage>, EngineError>> {
        Box::pin(async { Ok(None) })
    }
}

impl AcpBackend {
    fn start(&self, req: TurnRequest) -> Result<Turn, EngineError> {
        if let Some(acp) = &req.acp
            && acp.agent != self.launch.agent
        {
            return Err(EngineError::Config(format!(
                "turn is for agent {} but this backend runs {}",
                acp.agent, self.launch.agent
            )));
        }
        let client =
            AcpClient::spawn(&self.launch, &self.fence, &self.root).map_err(|err| match err {
                AcpError::Spawn(source) => EngineError::Spawn(source),
                other => EngineError::Process(other.to_string()),
            })?;

        let (public_tx, event_rx) = tokio::sync::mpsc::channel(EVENT_CAPACITY);
        let probe = public_tx.clone();
        let (event_tx, mut queued) = tokio::sync::mpsc::unbounded_channel();
        let (completion_tx, completion_rx) = tokio::sync::oneshot::channel();
        tokio::spawn(async move {
            while let Some(event) = queued.recv().await {
                if public_tx.send(event).await.is_err() {
                    break;
                }
            }
        });
        let control = TurnControl::new();
        let run = TurnRun {
            name: self.launch.name.clone(),
            agent: self.launch.agent.clone(),
            root: self.root.clone(),
            mode: req.mode,
            full_control: req.full_control.clone(),
            sink: self.sink.clone(),
            events: event_tx,
            probe,
            control: control.clone(),
            timeouts: req.timeouts,
            started: Instant::now(),
            session_id: None,
            options: Vec::new(),
            replaying: false,
            in_prompt: false,
            cancel_sent: None,
            tools_started: HashSet::new(),
            tools_ended: HashSet::new(),
        };
        tokio::spawn(run.run(client, req, completion_tx));
        Ok(Turn::new(event_rx, completion_rx, control))
    }
}

struct TurnRun {
    name: String,
    agent: AgentId,
    root: PathBuf,
    mode: TurnMode,
    full_control: Option<PathBuf>,
    sink: OptionsSink,
    events: tokio::sync::mpsc::UnboundedSender<EngineEvent>,
    probe: tokio::sync::mpsc::Sender<EngineEvent>,
    control: TurnControl,
    timeouts: TimeoutPolicy,
    started: Instant,
    session_id: Option<String>,
    options: Vec<ConfigOption>,
    replaying: bool,
    in_prompt: bool,
    cancel_sent: Option<Instant>,
    tools_started: HashSet<String>,
    tools_ended: HashSet<String>,
}

pub fn mcp_servers(mcp: Option<&McpAttach>) -> Vec<McpServerStdio> {
    let Some(mcp) = mcp else {
        return Vec::new();
    };
    let command = mcp.exe.to_string_lossy().into_owned();
    let mut servers = vec![McpServerStdio {
        name: "forge".to_owned(),
        command: command.clone(),
        args: mcp.server_args(),
        env: Vec::new(),
    }];
    servers.extend(mcp.user_servers().iter().map(|server| McpServerStdio {
        name: server.name.clone(),
        command: command.clone(),
        args: mcp.proxy_args(server),
        env: Vec::new(),
    }));
    servers
}

fn agent_mode(req: &TurnRequest) -> AgentMode {
    if req.mode == TurnMode::Build {
        return AgentMode::Build;
    }
    match req.acp.as_ref().map(|acp| acp.forge_mode) {
        Some(AgentMode::Ask) => AgentMode::Ask,
        _ => AgentMode::Plan,
    }
}

fn to_value<T: serde::Serialize>(value: T) -> Value {
    serde_json::to_value(value).unwrap_or(Value::Null)
}

impl TurnRun {
    async fn run(
        mut self,
        mut client: AcpClient,
        req: TurnRequest,
        completion: tokio::sync::oneshot::Sender<Result<TurnEnd, EngineError>>,
    ) {
        self.control.set_phase(TurnPhase::Running);
        let end = self.drive(&mut client, &req).await;
        if matches!(end, TurnEnd::Completed { .. }) {
            client
                .finish(EXIT_AFTER_REPLY.min(self.timeouts.kill_grace))
                .await;
        } else {
            client.terminate(self.timeouts.kill_grace);
        }
        self.control.set_phase(TurnPhase::Ended(end));
        let _ = self.events.send(EngineEvent::Exited { outcome: end });
        let _ = completion.send(Ok(end));
    }

    fn limits(&self, step: &'static str, step_timeout: Option<Duration>) -> Limits {
        Limits {
            step,
            step_timeout,
            idle: Some(self.timeouts.idle),
            ceiling: Some(self.started + self.timeouts.ceiling),
        }
    }

    fn emit(&self, event: EngineEvent) {
        let _ = self.events.send(event);
    }

    fn notice(&self, message: String) {
        tracing::warn!(agent = %self.agent, %message, "acp turn notice");
        self.emit(EngineEvent::Error {
            kind: EngineErrorKind::Process,
            message,
            recoverable: true,
        });
    }

    fn fatal(&self, kind: EngineErrorKind, message: String) {
        self.emit(EngineEvent::Error {
            kind,
            message,
            recoverable: false,
        });
    }

    fn publish_options(&self) {
        if !self.options.is_empty() {
            (self.sink)(&self.agent, &self.options);
        }
    }

    fn signed_out(&self, methods: &[String]) -> String {
        let name = &self.name;
        if methods.is_empty() {
            format!("{name} is not signed in. Sign in with {name}, then send again.")
        } else {
            format!(
                "{name} is not signed in. Sign in with {name} ({}), then send again.",
                methods.join(", ")
            )
        }
    }

    fn fail(
        &self,
        client: &AcpClient,
        step: &'static str,
        err: CallError,
        methods: &[String],
    ) -> TurnEnd {
        let name = &self.name;
        let tail = tail_suffix(&client.stderr_tail());
        let (kind, message, end) = match err {
            CallError::Stop(Stop::Interrupted) => return TurnEnd::Interrupted,
            CallError::Stop(Stop::Idle) => (
                EngineErrorKind::Timeout,
                format!(
                    "{name} sent nothing for {} s while Forge waited for {step}{tail}",
                    self.timeouts.idle.as_secs()
                ),
                TurnEnd::TimedOut {
                    kind: TimeoutKind::Idle,
                },
            ),
            CallError::Stop(Stop::Ceiling) => (
                EngineErrorKind::Timeout,
                format!(
                    "{name} ran past the {} s turn limit during {step}{tail}",
                    self.timeouts.ceiling.as_secs()
                ),
                TurnEnd::TimedOut {
                    kind: TimeoutKind::Ceiling,
                },
            ),
            CallError::Acp(AcpError::Timeout { stderr_tail, .. }) => (
                EngineErrorKind::Timeout,
                format!(
                    "{name} did not answer {step} in time{}",
                    tail_suffix(&stderr_tail)
                ),
                TurnEnd::TimedOut {
                    kind: TimeoutKind::Idle,
                },
            ),
            CallError::Acp(AcpError::Rpc { code, message }) if is_auth_error(code, &message) => (
                EngineErrorKind::Auth,
                self.signed_out(methods),
                TurnEnd::Failed {
                    kind: EngineErrorKind::Auth,
                },
            ),
            CallError::Acp(AcpError::NotSignedIn { methods }) => (
                EngineErrorKind::Auth,
                self.signed_out(&methods),
                TurnEnd::Failed {
                    kind: EngineErrorKind::Auth,
                },
            ),
            CallError::Acp(AcpError::Rpc { code, message }) => (
                EngineErrorKind::Process,
                format!("{name} failed at {step}: {message} (error {code})"),
                TurnEnd::Failed {
                    kind: EngineErrorKind::Process,
                },
            ),
            CallError::Acp(AcpError::Exited { code, stderr_tail }) => (
                EngineErrorKind::Process,
                format!(
                    "{name} exited{} before answering {step}{}",
                    code_suffix(code),
                    tail_suffix(&stderr_tail)
                ),
                TurnEnd::Failed {
                    kind: EngineErrorKind::Process,
                },
            ),
            CallError::Acp(err @ (AcpError::Protocol(_) | AcpError::Spawn(_))) => (
                EngineErrorKind::StreamMalformed,
                format!("{name} broke the protocol at {step}: {err}"),
                TurnEnd::Failed {
                    kind: EngineErrorKind::StreamMalformed,
                },
            ),
        };
        let logged: String = message.chars().take(1000).collect();
        tracing::warn!(agent = %self.agent, step, message = %logged, "acp turn failed");
        self.fatal(kind, message);
        end
    }

    async fn drive(&mut self, client: &mut AcpClient, req: &TurnRequest) -> TurnEnd {
        let init = match client
            .call(
                "initialize",
                to_value(InitializeParams::forge()),
                self.limits("initialize", Some(INITIALIZE_TIMEOUT)),
                self,
            )
            .await
        {
            Ok(init) => init,
            Err(err) => return self.fail(client, "initialize", err, &[]),
        };
        let init: InitializeResponse = match serde_json::from_value(init) {
            Ok(init) => init,
            Err(err) => {
                let err = CallError::Acp(AcpError::Protocol(format!("initialize reply: {err}")));
                return self.fail(client, "initialize", err, &[]);
            }
        };
        let methods: Vec<String> = init
            .auth_methods
            .iter()
            .map(|method| method.label().to_owned())
            .collect();
        let load_session = init.agent_capabilities.load_session;
        let cwd = self.root.to_string_lossy().into_owned();
        let mcp = mcp_servers(req.mcp.as_ref());

        let mut session = None;
        if let Some(token) = &req.resume {
            if load_session {
                let params = to_value(LoadSessionParams {
                    session_id: token.as_str().to_owned(),
                    cwd: cwd.clone(),
                    mcp_servers: mcp.clone(),
                });
                self.replaying = true;
                let loaded = client
                    .call(
                        "session/load",
                        params,
                        self.limits("session/load", Some(SESSION_TIMEOUT)),
                        self,
                    )
                    .await;
                self.replaying = false;
                match loaded {
                    Ok(result) => {
                        let reply = ConfigOptionsResponse::from_result(result);
                        session = Some((token.as_str().to_owned(), reply.config_options));
                    }
                    Err(CallError::Acp(AcpError::Rpc { code, message }))
                        if !is_auth_error(code, &message) =>
                    {
                        tracing::warn!(agent = %self.agent, code, %message, "acp session/load refused");
                    }
                    Err(err) => return self.fail(client, "session/load", err, &methods),
                }
            }
            if session.is_none() {
                self.notice(format!(
                    "{} could not resume its session; this turn starts fresh",
                    self.name
                ));
            }
        }
        let (session_id, raw_options) = match session {
            Some(session) => session,
            None => {
                let params = to_value(NewSessionParams {
                    cwd,
                    mcp_servers: mcp,
                });
                let result = match client
                    .call(
                        "session/new",
                        params,
                        self.limits("session/new", Some(SESSION_TIMEOUT)),
                        self,
                    )
                    .await
                {
                    Ok(result) => result,
                    Err(err) => return self.fail(client, "session/new", err, &methods),
                };
                match serde_json::from_value::<NewSessionResponse>(result) {
                    Ok(reply) => (reply.session_id, reply.config_options),
                    Err(err) => {
                        let err = AcpError::Protocol(format!("session/new reply: {err}"));
                        return self.fail(client, "session/new", CallError::Acp(err), &methods);
                    }
                }
            }
        };
        self.session_id = Some(session_id.clone());
        self.options = wire::config_options(&raw_options.unwrap_or_default());
        self.publish_options();

        if let Err(end) = self.apply_options(client, req, &session_id, &methods).await {
            return end;
        }

        let model = self
            .options
            .iter()
            .find(|option| option.category.as_deref() == Some("model"))
            .map(|option| option.current.clone());
        self.emit(EngineEvent::SessionStarted {
            engine: EngineKind::Acp,
            session_id: EngineSessionId::new(session_id.clone()),
            resume: load_session.then(|| ResumeToken::new(session_id.clone())),
            model,
        });

        self.in_prompt = true;
        let params = to_value(PromptParams {
            session_id,
            prompt: vec![TextBlock::new(req.prompt.clone())],
        });
        let result = client
            .call(
                "session/prompt",
                params,
                self.limits("session/prompt", None),
                self,
            )
            .await;
        if self.cancel_sent.is_some() {
            return TurnEnd::Interrupted;
        }
        let reply = match result {
            Ok(reply) => reply,
            Err(err) => return self.fail(client, "session/prompt", err, &methods),
        };
        let stop = match serde_json::from_value::<PromptResponse>(reply) {
            Ok(reply) => reply.stop_reason,
            Err(err) => {
                let err = AcpError::Protocol(format!("session/prompt reply: {err}"));
                return self.fail(client, "session/prompt", CallError::Acp(err), &methods);
            }
        };
        match stop.as_str() {
            "end_turn" => {}
            "cancelled" => return TurnEnd::Interrupted,
            "max_tokens" => {
                self.notice(format!("{} stopped: it reached its token limit", self.name))
            }
            "max_turn_requests" => self.notice(format!(
                "{} stopped: it reached its request limit for one turn",
                self.name
            )),
            "refusal" => self.notice(format!("{} refused to continue", self.name)),
            other => self.notice(format!("{} stopped: {other}", self.name)),
        }
        TurnEnd::Completed { exit_code: None }
    }

    fn wanted_options(&self, req: &TurnRequest) -> Vec<(String, String)> {
        let name = &self.name;
        let mut wanted: Vec<(String, String)> = Vec::new();
        let acp = req.acp.as_ref();
        let by_category = |category: &str| {
            self.options
                .iter()
                .find(|option| option.category.as_deref() == Some(category))
        };
        let model = acp
            .and_then(|acp| acp.model.clone())
            .or_else(|| req.model.clone());
        let effort = acp
            .and_then(|acp| acp.effort.clone())
            .or_else(|| req.effort.map(|effort| effort.as_str().to_owned()));
        let mut missing = Vec::new();
        for (category, label, value) in [
            ("model", "model", model),
            ("thought_level", "effort", effort),
        ] {
            let Some(value) = value else { continue };
            match by_category(category) {
                Some(option) => wanted.push((option.id.clone(), value)),
                None => missing.push(format!("{label} {value}")),
            }
        }

        let read_only = (self.mode == TurnMode::ReadOnly)
            .then(|| read_only_mode(&self.options, agent_mode(req)))
            .flatten();
        let mode_id = mode_option(&self.options).map(|option| option.id.clone());
        for (id, value) in acp.map(|acp| &acp.options).into_iter().flatten() {
            let Some(option) = self.options.iter().find(|option| &option.id == id) else {
                missing.push(format!("{id} {value}"));
                continue;
            };
            if self.mode == TurnMode::ReadOnly && mode_id.as_ref() == Some(id) {
                let bypass = option
                    .values
                    .iter()
                    .any(|known| &known.value == value && is_bypass_like(known));
                if read_only.is_some() || bypass {
                    continue;
                }
            }
            wanted.retain(|(known, _)| known != id);
            wanted.push((id.clone(), value.clone()));
        }
        if let Some((id, value)) = read_only {
            wanted.retain(|(known, _)| known != &id);
            wanted.push((id, value));
        }
        if !missing.is_empty() {
            self.notice(format!(
                "{name} does not offer {}; it uses its default",
                missing.join(", ")
            ));
        }
        wanted
    }

    async fn apply_options(
        &mut self,
        client: &mut AcpClient,
        req: &TurnRequest,
        session_id: &str,
        methods: &[String],
    ) -> Result<(), TurnEnd> {
        for (id, value) in self.wanted_options(req) {
            let Some(option) = self.options.iter().find(|option| option.id == id) else {
                continue;
            };
            if option.current == value {
                continue;
            }
            let label = option.name.clone();
            let params = to_value(SetConfigOptionParams {
                session_id: session_id.to_owned(),
                config_id: id.clone(),
                value: value.clone(),
            });
            match client
                .call(
                    "session/set_config_option",
                    params,
                    self.limits("session/set_config_option", Some(SET_OPTION_TIMEOUT)),
                    self,
                )
                .await
            {
                Ok(result) => {
                    let reply = ConfigOptionsResponse::from_result(result);
                    let options = wire::config_options(&reply.config_options.unwrap_or_default());
                    if options.is_empty() {
                        if let Some(option) = self.options.iter_mut().find(|option| option.id == id)
                        {
                            option.current = value.clone();
                        }
                    } else {
                        self.options = options;
                    }
                    self.publish_options();
                }
                Err(CallError::Acp(AcpError::Rpc { code, message }))
                    if !is_auth_error(code, &message) =>
                {
                    tracing::warn!(agent = %self.agent, %id, %value, code, %message, "acp option rejected");
                    self.notice(format!(
                        "{} rejected {} {value}; it uses its default",
                        self.name,
                        label.to_lowercase()
                    ));
                }
                Err(err) => {
                    return Err(self.fail(client, "session/set_config_option", err, methods));
                }
            }
        }
        Ok(())
    }

    fn turn_was_dropped(&self) -> bool {
        self.probe.is_closed() || Arc::strong_count(&self.control.shared) == 1
    }

    fn on_update(&mut self, update: SessionUpdate) {
        match update {
            SessionUpdate::ConfigOptionUpdate { config_options } => {
                let options = wire::config_options(&config_options);
                if !options.is_empty() {
                    self.options = options;
                    self.publish_options();
                }
            }
            SessionUpdate::CurrentModeUpdate { current_mode_id } => {
                let id = mode_option(&self.options).map(|option| option.id.clone());
                if let Some(option) = self
                    .options
                    .iter_mut()
                    .find(|option| Some(&option.id) == id.as_ref())
                {
                    option.current = current_mode_id;
                    self.publish_options();
                }
            }
            _ if self.replaying => {}
            SessionUpdate::AgentMessageChunk { content } => {
                if let Some(text) = wire::content_text(&content) {
                    self.emit(EngineEvent::TextDelta { text });
                }
            }
            SessionUpdate::AgentThoughtChunk { content } => {
                if let Some(text) = wire::content_text(&content) {
                    self.emit(EngineEvent::ThinkingDelta { text });
                }
            }
            SessionUpdate::ToolCall(call) => self.tool_call(call),
            SessionUpdate::ToolCallUpdate(update) => self.tool_update(update),
            SessionUpdate::UsageUpdate { used, size, cost } => {
                if let Some(tokens) = used {
                    self.emit(EngineEvent::ContextUsed {
                        tokens,
                        window: size.filter(|size| *size > 0),
                    });
                }
                let Some(cost) = cost.filter(|cost| cost.currency == "USD") else {
                    return;
                };
                if !cost.amount.is_finite() || cost.amount < 0.0 {
                    return;
                }
                let micros = (cost.amount * 1_000_000.0).round() as u64;
                self.emit(EngineEvent::Usage {
                    usage: TokenUsage {
                        cost_usd_micros: Some(micros),
                        ..TokenUsage::default()
                    },
                });
            }
            SessionUpdate::Other => {}
        }
    }

    fn tool_started(&mut self, id: &str, title: &str, kind: Option<&str>, input: String) {
        if !self.tools_started.insert(id.to_owned()) {
            return;
        }
        let name = if title.trim().is_empty() {
            kind.unwrap_or("tool").to_owned()
        } else {
            title.trim().to_owned()
        };
        self.emit(EngineEvent::ToolCallStarted {
            id: id.to_owned(),
            name,
            input_summary: ToolSummary::truncate(&input),
        });
    }

    fn tool_ended(&mut self, id: &str, status: Option<&str>, content: &[Value]) {
        let failed = match status {
            Some("completed") => false,
            Some("failed") => true,
            _ => return,
        };
        if !self.tools_ended.insert(id.to_owned()) {
            return;
        }
        self.emit(EngineEvent::ToolCallEnded {
            id: id.to_owned(),
            is_error: failed,
            output_summary: wire::tool_content_text(content)
                .map(|text| ToolSummary::truncate(&text)),
        });
    }

    fn tool_call(&mut self, call: ToolCall) {
        let input = tool_input(
            call.raw_input.as_ref(),
            call.locations.iter().map(|l| l.path.as_str()),
        );
        self.tool_started(&call.tool_call_id, &call.title, call.kind.as_deref(), input);
        self.tool_ended(&call.tool_call_id, call.status.as_deref(), &call.content);
    }

    fn tool_update(&mut self, update: ToolCallUpdate) {
        let input = tool_input(
            update.raw_input.as_ref(),
            update.locations.iter().flatten().map(|l| l.path.as_str()),
        );
        self.tool_started(
            &update.tool_call_id,
            update.title.as_deref().unwrap_or_default(),
            update.kind.as_deref(),
            input,
        );
        self.tool_ended(
            &update.tool_call_id,
            update.status.as_deref(),
            update.content.as_deref().unwrap_or_default(),
        );
    }

    fn permission(&mut self, out: &Outbox, id: Value, params: Value) {
        let params: RequestPermissionParams = match serde_json::from_value(params) {
            Ok(params) => params,
            Err(err) => {
                out.respond_error(
                    id,
                    wire::INVALID_PARAMS,
                    &format!("bad permission request: {err}"),
                );
                return;
            }
        };
        if self.cancel_sent.is_some() {
            out.respond(id, wire::permission_cancelled());
            return;
        }
        let call = &params.tool_call;
        let request = PermissionRequest {
            title: call.title.clone().unwrap_or_default(),
            kind: call.kind.clone(),
            locations: call
                .locations
                .iter()
                .flatten()
                .map(|location| PathBuf::from(&location.path))
                .collect(),
            options: params
                .options
                .iter()
                .map(|option| PermissionChoice {
                    id: option.option_id.clone(),
                    kind: option.kind.clone(),
                })
                .collect(),
        };
        match decide_permission(self.mode, &self.bounds(), &request) {
            PermissionDecision::Allow { option_id } => {
                out.respond(id, wire::permission_selected(&option_id));
            }
            PermissionDecision::Reject { option_id, notice } => {
                self.notice(notice);
                let outcome = match option_id {
                    Some(option_id) => wire::permission_selected(&option_id),
                    None => wire::permission_cancelled(),
                };
                out.respond(id, outcome);
            }
        }
    }

    fn bounds(&self) -> Bounds<'_> {
        match (&self.full_control, self.mode) {
            (Some(keep_out), TurnMode::Build) => Bounds::Free { keep_out },
            _ => Bounds::Inside(&self.root),
        }
    }

    fn read_file(&self, params: Value) -> Result<Value, String> {
        let params: ReadTextFileParams =
            serde_json::from_value(params).map_err(|err| format!("bad read request: {err}"))?;
        let path = self
            .bounds()
            .check(Path::new(&params.path), false)
            .map_err(|denied| format!("Forge refused reading {}: {denied}", params.path))?;
        let size = std::fs::metadata(&path)
            .map_err(|err| format!("cannot read {}: {err}", params.path))?
            .len();
        if size > MAX_READ_BYTES {
            return Err(format!(
                "Forge refused reading {}: it is larger than 4 MiB",
                params.path
            ));
        }
        let bytes =
            std::fs::read(&path).map_err(|err| format!("cannot read {}: {err}", params.path))?;
        let text = String::from_utf8(bytes).map_err(|_| {
            format!(
                "Forge refused reading {}: it is not UTF-8 text",
                params.path
            )
        })?;
        let content = if params.line.is_some() || params.limit.is_some() {
            let skip =
                usize::try_from(params.line.unwrap_or(1).saturating_sub(1)).unwrap_or(usize::MAX);
            let take = params.limit.map_or(usize::MAX, |limit| {
                usize::try_from(limit).unwrap_or(usize::MAX)
            });
            text.split_inclusive('\n').skip(skip).take(take).collect()
        } else {
            text
        };
        Ok(json!({ "content": content }))
    }

    fn write_file(&self, params: Value) -> Result<Value, String> {
        let params: WriteTextFileParams =
            serde_json::from_value(params).map_err(|err| format!("bad write request: {err}"))?;
        if self.mode == TurnMode::ReadOnly {
            return Err(format!(
                "Forge refused writing {}: writes are not allowed in a read-only turn",
                params.path
            ));
        }
        let path = self
            .bounds()
            .check(Path::new(&params.path), true)
            .map_err(|denied| format!("Forge refused writing {}: {denied}", params.path))?;
        write_atomic(&path, params.content.as_bytes())
            .map_err(|err| format!("cannot write {}: {err}", params.path))?;
        Ok(json!({}))
    }
}

fn write_atomic(path: &Path, bytes: &[u8]) -> std::io::Result<()> {
    let parent = path
        .parent()
        .ok_or_else(|| std::io::Error::other("the path has no folder"))?;
    let name = path
        .file_name()
        .ok_or_else(|| std::io::Error::other("the path has no file name"))?;
    std::fs::create_dir_all(parent)?;
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|elapsed| elapsed.subsec_nanos())
        .unwrap_or_default();
    let temp = parent.join(format!(
        ".{}.forge-{}-{nanos}.tmp",
        name.to_string_lossy(),
        std::process::id()
    ));
    std::fs::write(&temp, bytes)?;
    std::fs::rename(&temp, path).inspect_err(|_| {
        let _ = std::fs::remove_file(&temp);
    })
}

fn tool_input<'a>(raw: Option<&Value>, locations: impl Iterator<Item = &'a str>) -> String {
    match raw {
        Some(raw) if !raw.is_null() => raw.to_string(),
        _ => locations.collect::<Vec<_>>().join(", "),
    }
}

impl Handler for TurnRun {
    fn notification(&mut self, _out: &Outbox, method: &str, params: Value) {
        if method != "session/update" {
            tracing::debug!(agent = %self.agent, method, "acp notification ignored");
            return;
        }
        let Ok(notification) = serde_json::from_value::<SessionNotification>(params) else {
            tracing::debug!(agent = %self.agent, "acp session/update without an update");
            return;
        };
        match SessionUpdate::parse(notification.update) {
            Some(update) => self.on_update(update),
            None => tracing::debug!(agent = %self.agent, "acp session/update not understood"),
        }
    }

    fn request(&mut self, out: &Outbox, id: Value, method: &str, params: Value) {
        let result = match method {
            "session/request_permission" => {
                self.permission(out, id, params);
                return;
            }
            "fs/read_text_file" => self.read_file(params),
            "fs/write_text_file" => {
                let result = self.write_file(params);
                if let Err(reason) = &result
                    && reason.starts_with("Forge refused")
                {
                    self.notice(reason.clone());
                }
                result
            }
            _ => {
                out.respond_error(
                    id,
                    wire::METHOD_NOT_FOUND,
                    &format!("{method} is not served"),
                );
                return;
            }
        };
        match result {
            Ok(value) => out.respond(id, value),
            Err(reason) => {
                tracing::warn!(agent = %self.agent, method, %reason, "acp file request refused");
                out.respond_error(id, wire::INVALID_PARAMS, &reason);
            }
        }
    }

    fn tick(&mut self, out: &Outbox) -> Option<Stop> {
        if self.turn_was_dropped() {
            return Some(Stop::Interrupted);
        }
        if let Some(sent) = self.cancel_sent {
            return (sent.elapsed() >= self.timeouts.kill_grace).then_some(Stop::Interrupted);
        }
        if !self.control.interrupt_requested() {
            return None;
        }
        match (&self.session_id, self.in_prompt) {
            (Some(session_id), true) => {
                out.notify(
                    "session/cancel",
                    to_value(CancelParams {
                        session_id: session_id.clone(),
                    }),
                );
                self.cancel_sent = Some(Instant::now());
                None
            }
            _ => Some(Stop::Interrupted),
        }
    }
}
