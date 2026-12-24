//! The CLI registry: a data table keyed by `EngineKind` describing how each engine CLI
//! is launched, plus construction of a [`LaunchSpec`] from a detection and a request.

use std::collections::BTreeMap;
use std::ffi::OsString;
use std::path::PathBuf;

use forge_core::attach::ImageSupport;
use forge_core::engine::EngineKind;

use crate::backend::{Capabilities, McpAttach, McpMode, McpServerLaunch, TurnRequest};
use crate::detect::DetectedCli;
use crate::error::EngineError;
use crate::resolve::ResolvedProgram;

pub const RESUME_PLACEHOLDER: &str = "{resume}";
pub const MODEL_PLACEHOLDER: &str = "{model}";
pub const EFFORT_PLACEHOLDER: &str = "{effort}";
pub const CLAUDE_TOOLS_LEFT_OUT: [&str; 12] = [
    "EnterWorktree",
    "Artifact",
    "ArtifactComments",
    "ArtifactData",
    "ScheduleWakeup",
    "CronCreate",
    "CronDelete",
    "CronList",
    "RemoteTrigger",
    "ShareOnboardingGuide",
    "ReportFindings",
    "Workflow",
];
/// Maximum prompt length passed through argv, in UTF-16 code units. Windows command
/// lines cap near 32767; Forge rejects earlier rather than relying on the OS error.
pub const MAX_ARGV_PROMPT_UTF16: usize = 30000;

pub enum NonInteractiveMode {
    /// Exact argument prefix for a headless streaming turn.
    EngineArgs(&'static [&'static str]),
}

pub enum PromptMode {
    Stdin {
        /// Close stdin after writing (most CLIs read to EOF).
        close_after_write: bool,
    },
    /// Passed as an argument: positional when `flag` is `None`, or after a flag.
    Argv { flag: Option<&'static str> },
}

pub enum ResumeMode {
    /// The CLI cannot resume headlessly.
    Unsupported,
    /// Full replacement for the noninteractive args when resuming, with
    /// [`RESUME_PLACEHOLDER`] marking where the token goes.
    EngineArgs(&'static [&'static str]),
}

pub enum StreamFormat {
    Ndjson,
}

/// How plan/quota usage is read outside a turn.
pub enum PlanUsageMode {
    /// No documented headless reader. Forge never scrapes account pages.
    Unsupported,
    /// A CLI command that prints usage, run through the same resolver, fence and timeout.
    EngineCommand(&'static [&'static str]),
}

/// Per-engine arguments selecting what a turn may do. Never a bypass flag:
/// `--dangerously-skip-permissions`, `bypassPermissions`,
/// `--dangerously-bypass-approvals-and-sandbox`, `--yolo` and `--auto` approvals are
/// banned in both modes.
pub struct ModeArgs {
    pub read_only: &'static [&'static str],
    pub build: &'static [&'static str],
    pub full: &'static [&'static str],
}

pub struct CliSpec {
    pub kind: EngineKind,
    /// The command name resolved on PATH.
    pub command: &'static str,
    pub capabilities: Capabilities,
    pub version_args: &'static [&'static str],
    pub noninteractive: NonInteractiveMode,
    pub prompt: PromptMode,
    pub resume: ResumeMode,
    pub stream: StreamFormat,
    /// Mode selection arguments, appended to both fresh and resumed turns.
    pub mode_args: ModeArgs,
    /// Model override arguments, with [`MODEL_PLACEHOLDER`] for the value.
    pub model_args: &'static [&'static str],
    /// Effort arguments, with [`EFFORT_PLACEHOLDER`] for the lowercase level.
    /// Empty means the engine has no documented effort flag and effort is ignored.
    pub effort_args: &'static [&'static str],
    /// Engine-specific environment additions. Never fence variables: `ProcessFence`
    /// owns the baseline and these must not replace it.
    pub extra_env: &'static [(&'static str, &'static str)],
    pub mcp: McpMode,
    pub plan_usage: PlanUsageMode,
}

const CLAUDE_ASKS_FIRST: &str = "default";

// where each row's flags come from.
fn builtin_specs() -> Vec<CliSpec> {
    vec![
        CliSpec {
            kind: EngineKind::Claude,
            command: "claude",
            capabilities: Capabilities {
                streaming_text: true,
                thinking: true,
                tool_calls: true,
                usage: true,
                exact_cost: true,
                resume: true,
                plan_usage: true,
                effort: true,
            },
            version_args: &["--version"],
            noninteractive: NonInteractiveMode::EngineArgs(&[
                "-p",
                "--output-format",
                "stream-json",
                "--verbose",
            ]),
            prompt: PromptMode::Argv { flag: None },
            resume: ResumeMode::EngineArgs(&[
                "-p",
                "--output-format",
                "stream-json",
                "--verbose",
                "--resume",
                RESUME_PLACEHOLDER,
            ]),
            stream: StreamFormat::Ndjson,
            mode_args: ModeArgs {
                read_only: &["--permission-mode", "plan"],
                build: &["--permission-mode", "acceptEdits"],
                full: &["--permission-mode", "acceptEdits"],
            },
            model_args: &["--model", MODEL_PLACEHOLDER],
            effort_args: &["--effort", EFFORT_PLACEHOLDER],
            extra_env: &[
                ("CLAUDE_BASH_MAINTAIN_PROJECT_WORKING_DIR", "1"),
                ("CLAUDE_CODE_MCP_TOOL_IDLE_TIMEOUT", "18000000"),
            ],
            mcp: McpMode::InlineJson,
            plan_usage: PlanUsageMode::Unsupported,
        },
        CliSpec {
            kind: EngineKind::Codex,
            command: "codex",
            capabilities: Capabilities {
                streaming_text: true,
                thinking: false,
                tool_calls: true,
                usage: true,
                exact_cost: false,
                resume: true,
                plan_usage: true,
                effort: true,
            },
            version_args: &["--version"],
            noninteractive: NonInteractiveMode::EngineArgs(&[
                "exec",
                "--json",
                "--skip-git-repo-check",
            ]),
            prompt: PromptMode::Stdin {
                close_after_write: true,
            },
            resume: ResumeMode::EngineArgs(&[
                "exec",
                "resume",
                "--json",
                "--skip-git-repo-check",
                RESUME_PLACEHOLDER,
            ]),
            stream: StreamFormat::Ndjson,
            mode_args: ModeArgs {
                read_only: &["-c", "sandbox_mode=\"read-only\""],
                build: &["-c", "sandbox_mode=\"workspace-write\""],
                full: &["-c", "sandbox_mode=\"danger-full-access\""],
            },
            model_args: &["-m", MODEL_PLACEHOLDER],
            effort_args: &["-c", "model_reasoning_effort=\"{effort}\""],
            extra_env: &[],
            mcp: McpMode::TomlConfig,
            plan_usage: PlanUsageMode::EngineCommand(&["app-server"]),
        },
    ]
}

pub struct CliRegistry {
    specs: BTreeMap<EngineKind, CliSpec>,
}

impl CliRegistry {
    /// The builtin table: claude, codex.
    pub fn builtin() -> Self {
        CliRegistry {
            specs: builtin_specs().into_iter().map(|s| (s.kind, s)).collect(),
        }
    }

    /// A table built from explicit rows, one per kind (a later row replaces an earlier
    /// one). Used by tests that point an engine row at a fake engine.
    pub fn from_specs(specs: impl IntoIterator<Item = CliSpec>) -> Self {
        CliRegistry {
            specs: specs.into_iter().map(|s| (s.kind, s)).collect(),
        }
    }

    pub fn kinds(&self) -> impl Iterator<Item = EngineKind> + '_ {
        self.specs.keys().copied()
    }

    pub fn spec(&self, kind: EngineKind) -> Option<&CliSpec> {
        self.specs.get(&kind)
    }

    /// Build the launch for one turn. No shell is ever part of the argv, except the
    /// documented hidden `cmd.exe /d /c` fallback for unrecognized batch shims, and that
    /// combination is rejected for argv prompts because `cmd` metacharacter quoting
    /// would make the prompt unsafe.
    pub fn build_launch(
        &self,
        kind: EngineKind,
        detected: &DetectedCli,
        req: &TurnRequest,
    ) -> Result<LaunchSpec, EngineError> {
        let spec = self
            .spec(kind)
            .ok_or(EngineError::Unsupported("engine not in the CLI registry"))?;

        let template = if req.resume.is_some() {
            match spec.resume {
                ResumeMode::Unsupported => {
                    return Err(EngineError::Unsupported("engine does not support resume"));
                }
                ResumeMode::EngineArgs(args) => args,
            }
        } else {
            match spec.noninteractive {
                NonInteractiveMode::EngineArgs(args) => args,
            }
        };

        let mut args: Vec<OsString> = Vec::new();
        let mut resume_substituted = req.resume.is_none();
        for part in template {
            if *part == RESUME_PLACEHOLDER {
                if let Some(token) = &req.resume {
                    args.push(OsString::from(token.as_str()));
                    resume_substituted = true;
                }
            } else {
                args.push(OsString::from(part));
            }
        }
        if !resume_substituted {
            return Err(EngineError::Config(
                "resume args template has no {resume} placeholder".to_string(),
            ));
        }

        let mode_args = match req.mode {
            crate::backend::TurnMode::ReadOnly => spec.mode_args.read_only,
            crate::backend::TurnMode::Build if req.full_control.is_some() => spec.mode_args.full,
            crate::backend::TurnMode::Build => spec.mode_args.build,
        };
        let tuning = req
            .mcp
            .as_ref()
            .and_then(|mcp| mcp.direct.as_ref())
            .map(|direct| &direct.tuning);
        let asked = (req.ask_first && req.mode == crate::backend::TurnMode::Build)
            .then_some(CLAUDE_ASKS_FIRST);
        let mut after_mode_flag = false;
        for part in mode_args {
            let replaced = after_mode_flag
                .then(|| tuning.and_then(|t| t.permission_mode.as_deref()).or(asked))
                .flatten();
            args.push(OsString::from(replaced.unwrap_or(*part)));
            after_mode_flag = *part == "--permission-mode";
        }

        if let Some(model) = &req.model {
            if forge_core::agent::ModelId::try_from(model.clone()).is_err() {
                return Err(EngineError::Config(
                    "model must be non-empty, at most 128 characters, contain no control characters, and not start with '-'".to_string(),
                ));
            }
            for part in spec.model_args {
                if *part == MODEL_PLACEHOLDER {
                    args.push(OsString::from(model));
                } else {
                    args.push(OsString::from(part));
                }
            }
        }

        if let Some(effort) = req.effort {
            for part in spec.effort_args {
                args.push(OsString::from(
                    part.replace(EFFORT_PLACEHOLDER, effort.as_str()),
                ));
            }
        }

        if let Some(file) = req
            .claude_settings
            .as_ref()
            .filter(|_| kind == EngineKind::Claude)
        {
            let mut flag = OsString::from("--settings=");
            flag.push(file);
            args.push(flag);
        }

        if let Some(mcp) = &req.mcp {
            if let Some(direct) = &mcp.direct {
                if spec.mcp != McpMode::InlineJson {
                    return Err(EngineError::Unsupported(
                        "a direct MCP server is only built for the claude launch",
                    ));
                }
                args.push(OsString::from(format!(
                    "--mcp-config={}",
                    direct.config_json()
                )));
                let mut allowed = direct.tuning.allowed_builtin.clone();
                allowed.extend(direct.engine_tool_names());
                if !allowed.is_empty() {
                    args.push(OsString::from(format!(
                        "--allowedTools={}",
                        allowed.join(",")
                    )));
                }
                if direct.strict {
                    args.push(OsString::from("--strict-mcp-config"));
                }
                args.extend(direct.tuning.args.iter().map(OsString::from));
            } else {
                match spec.mcp {
                    McpMode::InlineJson => {
                        // Both options are variadic; `=<value>` keeps the value in one argv
                        // item so the positional prompt cannot be swallowed as another value.
                        args.push(OsString::from(format!(
                            "--mcp-config={}",
                            claude_mcp_json(mcp)
                        )));
                        let mut allowed = mcp.allowed_tools();
                        for server in mcp.user_servers() {
                            allowed.extend(server.engine_tool_names());
                        }
                        args.push(OsString::from(format!(
                            "--allowedTools={}",
                            allowed.join(",")
                        )));
                        let asks = matches!(req.mode, crate::backend::TurnMode::Build)
                            && mcp.scope.allows_build();
                        let mut left_out = CLAUDE_TOOLS_LEFT_OUT.to_vec();
                        if !asks {
                            left_out.push(forge_core::surface::engine_permission::QUESTION_TOOL);
                        }
                        args.push(OsString::from(format!(
                            "--disallowedTools={}",
                            left_out.join(",")
                        )));
                        if asks {
                            args.push(OsString::from(format!(
                                "--permission-prompt-tool={}",
                                forge_core::surface::engine_permission::PERMISSION_TOOL_ENGINE
                            )));
                        }
                    }
                    McpMode::TomlConfig => {
                        args.push(OsString::from("-c"));
                        args.push(OsString::from(format!(
                            "mcp_servers.forge.command={}",
                            toml_basic_string(&mcp.exe.to_string_lossy())
                        )));
                        args.push(OsString::from("-c"));
                        let values = mcp
                            .server_args()
                            .iter()
                            .map(|arg| toml_basic_string(arg))
                            .collect::<Vec<_>>()
                            .join(",");
                        args.push(OsString::from(format!("mcp_servers.forge.args=[{values}]")));
                        args.push(OsString::from("-c"));
                        args.push(OsString::from("mcp_servers.forge.tool_timeout_sec=600"));
                        let tools = mcp.scope.tool_names();
                        let enabled = tools
                            .iter()
                            .map(|tool| toml_basic_string(tool))
                            .collect::<Vec<_>>()
                            .join(",");
                        args.push(OsString::from("-c"));
                        args.push(OsString::from(format!(
                            "mcp_servers.forge.enabled_tools=[{enabled}]"
                        )));
                        for tool in tools {
                            args.push(OsString::from("-c"));
                            args.push(OsString::from(format!(
                                "mcp_servers.forge.tools.{tool}.approval_mode=\"approve\""
                            )));
                        }
                        for server in mcp.user_servers() {
                            codex_server_args(&mut args, mcp, &server);
                        }
                    }
                    McpMode::AcpSession | McpMode::Unsupported => {}
                }
            }
            if spec.mcp == McpMode::Unsupported {
                return Err(EngineError::Unsupported(
                    "engine has no supported per-turn MCP mechanism and cannot lead a pair",
                ));
            }
        }

        let mut prompt = req.prompt.clone();
        if prompt.trim().is_empty() && !req.images.is_empty() {
            prompt = forge_core::attach::IMAGE_ONLY_PROMPT.to_owned();
        }
        if !req.images.is_empty() {
            match forge_core::attach::image_support(kind) {
                ImageSupport::Flag => {
                    for image in &req.images {
                        args.push(OsString::from("-i"));
                        args.push(image.clone().into_os_string());
                    }
                }
                ImageSupport::ByPath => {
                    let mut dirs: Vec<&std::path::Path> = Vec::new();
                    for image in &req.images {
                        if let Some(dir) = image.parent()
                            && !dirs.contains(&dir)
                        {
                            dirs.push(dir);
                        }
                    }
                    for dir in dirs {
                        let mut flag = OsString::from("--add-dir=");
                        flag.push(dir);
                        args.push(flag);
                    }
                    prompt = prompt_naming_images(&prompt, &req.images);
                }
                ImageSupport::None => {}
            }
        }

        let uses_cmd_fallback = matches!(detected.program, ResolvedProgram::CmdShim { .. });
        let mut stdin = StdinPlan::Null;
        match spec.prompt {
            PromptMode::Stdin { close_after_write } => {
                let bytes = prompt.clone().into_bytes();
                stdin = if close_after_write {
                    StdinPlan::WriteThenClose(bytes)
                } else {
                    StdinPlan::WriteThenKeepOpen(bytes)
                };
            }
            PromptMode::Argv { flag } => {
                if uses_cmd_fallback {
                    return Err(EngineError::Unsupported(
                        "argv prompt through a cmd.exe batch fallback is unsafe",
                    ));
                }
                if prompt.encode_utf16().count() > MAX_ARGV_PROMPT_UTF16 {
                    return Err(EngineError::Config(format!(
                        "argv prompt is over {MAX_ARGV_PROMPT_UTF16} UTF-16 code units"
                    )));
                }
                if let Some(flag) = flag {
                    args.push(OsString::from(flag));
                    args.push(OsString::from(&prompt));
                } else if prompt.starts_with('-') {
                    // A positional prompt starting with `-` would be parsed as an option
                    // (`--dangerously-skip-permissions` would become a flag). A leading
                    // space keeps it positional and does not change what the model reads.
                    args.push(OsString::from(format!(" {prompt}")));
                } else {
                    args.push(OsString::from(&prompt));
                }
            }
        }

        let (program, mut prefix) = launch_prefix(&detected.program);
        prefix.extend(args);

        let mut env: Vec<(OsString, OsString)> = spec
            .extra_env
            .iter()
            .map(|(k, v)| (OsString::from(k), OsString::from(v)))
            .collect();
        if req.notes_only && kind == EngineKind::Claude {
            env.push(("CLAUDE_CODE_DISABLE_AUTO_MEMORY".into(), "1".into()));
        }
        if let Some(tuning) = tuning {
            env.extend(
                tuning
                    .env
                    .iter()
                    .map(|(k, v)| (OsString::from(k), OsString::from(v))),
            );
        }

        Ok(LaunchSpec {
            program,
            args: prefix,
            env,
            stdin,
        })
    }
}

pub(crate) fn launch_prefix(program: &ResolvedProgram) -> (PathBuf, Vec<OsString>) {
    match program {
        ResolvedProgram::Native { executable } => (executable.clone(), Vec::new()),
        ResolvedProgram::NodeScript { node, script, .. } => {
            (node.clone(), vec![script.clone().into_os_string()])
        }
        ResolvedProgram::CmdShim { shim } => (
            cmd_exe_path(),
            vec![
                OsString::from("/d"),
                OsString::from("/c"),
                shim.clone().into_os_string(),
            ],
        ),
    }
}

/// The prompt plus the stored image files, for a CLI that reads images by path.
fn prompt_naming_images(prompt: &str, images: &[PathBuf]) -> String {
    let mut text = format!("{prompt}\n\nAttached images (open each one with your file read tool):");
    for image in images {
        text.push_str("\n- ");
        text.push_str(&image.to_string_lossy());
    }
    text
}

pub const CLAUDE_TOOL_TIMEOUT_MS: u64 = 5 * 60 * 60 * 1_000;

fn claude_mcp_json(mcp: &McpAttach) -> String {
    let command = mcp.exe.to_string_lossy();
    let mut servers = serde_json::Map::new();
    servers.insert(
        "forge".to_owned(),
        serde_json::json!({
            "command": command,
            "args": mcp.server_args(),
            "timeout": CLAUDE_TOOL_TIMEOUT_MS,
        }),
    );
    for server in mcp.user_servers() {
        servers.insert(
            server.name.clone(),
            serde_json::json!({"command": command, "args": mcp.proxy_args(&server)}),
        );
    }
    serde_json::json!({ "mcpServers": servers }).to_string()
}

fn codex_server_args(args: &mut Vec<OsString>, mcp: &McpAttach, server: &McpServerLaunch) {
    let key = format!("mcp_servers.{}", server.name);
    let quoted = |values: &[String]| {
        values
            .iter()
            .map(|value| toml_basic_string(value))
            .collect::<Vec<_>>()
            .join(",")
    };
    let mut set = |value: String| {
        args.push(OsString::from("-c"));
        args.push(OsString::from(value));
    };
    set(format!(
        "{key}.command={}",
        toml_basic_string(&mcp.exe.to_string_lossy())
    ));
    set(format!("{key}.args=[{}]", quoted(&mcp.proxy_args(server))));
    set(format!(
        "{key}.enabled_tools=[{}]",
        quoted(&server.allowed_tools)
    ));
    for tool in &server.allowed_tools {
        set(format!("{key}.tools.{tool}.approval_mode=\"approve\""));
    }
}

/// Quote one string as a TOML basic string. Basic strings (not literal strings) are
/// used because they can represent both Windows backslashes and apostrophes.
fn toml_basic_string(value: &str) -> String {
    let mut out = String::with_capacity(value.len() + 2);
    out.push('"');
    for ch in value.chars() {
        match ch {
            '\\' => out.push_str("\\\\"),
            '"' => out.push_str("\\\""),
            '\u{08}' => out.push_str("\\b"),
            '\t' => out.push_str("\\t"),
            '\n' => out.push_str("\\n"),
            '\u{0c}' => out.push_str("\\f"),
            '\r' => out.push_str("\\r"),
            ch if ch < '\u{20}' => out.push_str(&format!("\\u{:04X}", ch as u32)),
            ch => out.push(ch),
        }
    }
    out.push('"');
    out
}

/// `cmd.exe` resolved through the system root, never through PATH or the working
/// directory, so a project-local `cmd.exe` cannot be picked up.
pub(crate) fn cmd_exe_path() -> PathBuf {
    let root = std::env::var_os("SystemRoot").unwrap_or_else(|| OsString::from(r"C:\Windows"));
    PathBuf::from(root).join(r"System32\cmd.exe")
}

/// A fully built process launch. The fence owns the baseline environment and working
/// directory; this carries only what the engine adds.
pub struct LaunchSpec {
    /// The program to spawn.
    pub program: PathBuf,
    /// Arguments, including node prefix arguments for [`ResolvedProgram::NodeScript`].
    pub args: Vec<OsString>,
    /// Engine-specific environment additions only.
    pub env: Vec<(OsString, OsString)>,
    /// What happens with stdin.
    pub stdin: StdinPlan,
}

/// The stdin behavior of a launch.
pub enum StdinPlan {
    /// stdin is null.
    Null,
    /// Write the bytes, then close stdin.
    WriteThenClose(Vec<u8>),
    /// Write the bytes, keep stdin open.
    WriteThenKeepOpen(Vec<u8>),
}
