use serde::{Deserialize, Serialize};
use serde_json::Value;

use super::approval::{Intent, input_targets};
use super::catalogue::cut;
use super::grants::PERSON_PAGE;
use super::mcp::names_a_secret;
use super::plugins::redact_secrets;

pub const PERMISSION_TOOL: &str = "permission_prompt";
pub const PERMISSION_TOOL_ENGINE: &str = "mcp__forge__permission_prompt";
pub const BASH_ANY: &str = "bash";
pub const TOOL_ANY: &str = "tool";
const BASH_PREFIX: &str = "bash.";
const TOOL_PREFIX: &str = "tool.";
const EXACT_PREFIX: &str = "only:";
const EXACT_BYTES: usize = 2_000;
pub const MAX_INPUT_BYTES: usize = 64 * 1024;
pub const MAX_TOOL_NAME_BYTES: usize = 128;
const MAX_TOOL_USE_ID_BYTES: usize = 128;
pub const QUESTION_TOOL: &str = "AskUserQuestion";
const RULE_KEY_BYTES: usize = 64;
const PROGRAM_BYTES: usize = 32;
const COMMAND_CHARS: usize = 1_200;
const WHAT_COMMAND_CHARS: usize = 100;
const MESSAGE_CHARS: usize = 600;
const CARD_ROWS: usize = 8;
const CARD_ROW_CHARS: usize = 60;
const GIT_REDIRECTS: &[&str] = &["--config-env", "--exec-path", "--git-dir", "--work-tree"];
const GIT_VALUED: &[&str] = &["--attr-source", "--namespace", "--super-prefix"];
const SHELL_OPERATORS: &[char] = &[
    ';', '&', '|', '<', '>', '$', '`', '(', ')', '{', '}', '\n', '\r', '\'', '"', '\\', '*', '?',
    '~', '!', '#',
];
const NEVER_RULED_PROGRAMS: &[&str] = &[
    "bash",
    "sh",
    "zsh",
    "fish",
    "dash",
    "cmd",
    "powershell",
    "pwsh",
    "wsl",
    "conhost",
    "return",
    "exit",
    "throw",
    "setsid",
    "stdbuf",
    "caffeinate",
    "watch",
    "arch",
    "coproc",
    "noglob",
    "nocorrect",
    "env",
    "sudo",
    "doas",
    "su",
    "xargs",
    "eval",
    "exec",
    "nohup",
    "timeout",
    "time",
    "nice",
    "command",
    "builtin",
    "source",
    "start",
    "runas",
    "iex",
    "invoke-expression",
    "icm",
    "invoke-command",
    "saps",
    "start-process",
    "sajb",
    "start-job",
    "r",
    "ihy",
    "invoke-history",
    "ii",
    "invoke-item",
    "foreach",
    "foreach-object",
    "new-object",
    "add-type",
    "iwmi",
    "invoke-wmimethod",
    "icim",
    "invoke-cimmethod",
];
const POWERSHELL_OPERATORS: &[char] = &['@', '%', '=', '[', ']', ','];

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PermissionAsk {
    pub tool_name: String,
    pub input: Value,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tool_use_id: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "behavior", rename_all = "snake_case")]
pub enum PermissionVerdict {
    Allow {
        #[serde(rename = "updatedInput")]
        updated_input: Value,
    },
    Deny {
        message: String,
    },
}

impl PermissionVerdict {
    pub fn deny(message: impl AsRef<str>) -> Self {
        PermissionVerdict::Deny {
            message: cut(message.as_ref(), MESSAGE_CHARS),
        }
    }

    pub fn allow(ask: &PermissionAsk) -> Self {
        PermissionVerdict::Allow {
            updated_input: ask.input.clone(),
        }
    }

    pub fn answered(ask: &PermissionAsk, answers: &Value) -> Self {
        let mut input = ask.input.clone();
        let given: serde_json::Map<String, Value> = answers
            .as_object()
            .into_iter()
            .flatten()
            .filter(|(_, answer)| answer.is_string())
            .map(|(asked, answer)| (asked.clone(), answer.clone()))
            .collect();
        input["answers"] = Value::Object(given);
        PermissionVerdict::Allow {
            updated_input: input,
        }
    }

    pub fn is_allow(&self) -> bool {
        matches!(self, PermissionVerdict::Allow { .. })
    }

    pub fn answer_text(&self) -> String {
        serde_json::to_string(self).unwrap_or_else(|_| {
            r#"{"behavior":"deny","message":"Forge could not encode its answer, so this was denied."}"#
                .to_owned()
        })
    }
}

pub fn parse_ask(arguments: &Value) -> Result<PermissionAsk, String> {
    let Some(fields) = arguments.as_object() else {
        return Err("the permission request is not a JSON object".to_owned());
    };
    let tool_name = fields
        .get("tool_name")
        .and_then(Value::as_str)
        .ok_or_else(|| "the permission request has no tool_name".to_owned())?;
    if tool_name.is_empty()
        || tool_name.len() > MAX_TOOL_NAME_BYTES
        || tool_name.chars().any(char::is_control)
    {
        return Err("the permission request has an unusable tool_name".to_owned());
    }
    let input = fields
        .get("input")
        .filter(|input| input.is_object())
        .ok_or_else(|| "the permission request has no input object".to_owned())?;
    let size = serde_json::to_string(input).map_or(usize::MAX, |text| text.len());
    if size > MAX_INPUT_BYTES {
        return Err(format!(
            "the tool input is {size} bytes, over Forge's {MAX_INPUT_BYTES}-byte limit for an approval card"
        ));
    }
    let tool_use_id = fields
        .get("tool_use_id")
        .and_then(Value::as_str)
        .filter(|id| id.len() <= MAX_TOOL_USE_ID_BYTES && !id.chars().any(char::is_control))
        .map(str::to_owned);
    Ok(PermissionAsk {
        tool_name: tool_name.to_owned(),
        input: input.clone(),
        tool_use_id,
    })
}

fn is_shell(tool: &str) -> bool {
    matches!(tool, "Bash" | "PowerShell")
}

fn shell_command(ask: &PermissionAsk) -> Option<&str> {
    is_shell(&ask.tool_name)
        .then(|| ask.input.get("command").and_then(Value::as_str))
        .flatten()
}

fn plain_program(ask: &PermissionAsk) -> Option<&str> {
    let command = shell_command(ask)?;
    if command.contains(SHELL_OPERATORS)
        || (ask.tool_name == "PowerShell" && command.contains(POWERSHELL_OPERATORS))
    {
        return None;
    }
    let program = command.split_whitespace().next()?;
    let usable = program.len() <= PROGRAM_BYTES
        && program
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b'-'))
        && program
            .bytes()
            .next()
            .is_some_and(|b| b.is_ascii_alphanumeric());
    (usable && !redirects_git(program, command)).then_some(program)
}

fn redirects_git(program: &str, command: &str) -> bool {
    let program = program.to_ascii_lowercase();
    if program != "git" && program != "git.exe" {
        return false;
    }
    let mut words = command.split_whitespace().skip(1);
    while let Some(word) = words.next().filter(|word| word.starts_with('-')) {
        if matches!(word, "-c" | "-C") || GIT_REDIRECTS.iter().any(|flag| word.starts_with(flag)) {
            return true;
        }
        if GIT_VALUED.contains(&word) {
            words.next();
        }
    }
    false
}

fn rule_name(name: &str) -> bool {
    !name.is_empty()
        && name
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b'-'))
}

pub fn rule_key(ask: &PermissionAsk) -> String {
    if is_shell(&ask.tool_name) {
        return match plain_program(ask) {
            Some(program) => format!("{BASH_ANY}.{}", program.to_ascii_lowercase()),
            None => BASH_ANY.to_owned(),
        };
    }
    let key = format!("{TOOL_ANY}.{}", ask.tool_name);
    if rule_name(&ask.tool_name) && key.len() <= RULE_KEY_BYTES {
        key
    } else {
        TOOL_ANY.to_owned()
    }
}

pub fn exact_key(ask: &PermissionAsk) -> Option<String> {
    engine_rule_refusal(&rule_key(ask))?;
    let command = shell_command(ask)?;
    let key = format!("{EXACT_PREFIX}{}:{command}", ask.tool_name);
    engine_rule_refusal(&key).is_none().then_some(key)
}

pub fn exact_command(id: &str) -> Option<&str> {
    let (tool, command) = id.strip_prefix(EXACT_PREFIX)?.split_once(':')?;
    is_shell(tool).then_some(command)
}

pub fn is_engine_action(id: &str) -> bool {
    id == BASH_ANY
        || id == TOOL_ANY
        || [BASH_PREFIX, TOOL_PREFIX, EXACT_PREFIX]
            .iter()
            .any(|prefix| id.starts_with(prefix))
}

pub fn is_own_tool(id: &str) -> bool {
    id.strip_prefix(TOOL_PREFIX) == Some(PERMISSION_TOOL_ENGINE)
}

pub fn engine_rule_refusal(id: &str) -> Option<String> {
    if id == BASH_ANY {
        return Some(
            "a shell command with quotes, operators, variables or several commands asks every time, and no rule covers it".to_owned(),
        );
    }
    if id == TOOL_ANY {
        return Some(
            "this tool's name is too long or unusual for a rule, so it asks every time".to_owned(),
        );
    }
    if id.starts_with(EXACT_PREFIX) {
        return match exact_command(id) {
            Some(command) if command.trim().is_empty() => {
                Some("a rule for one command needs the command".to_owned())
            }
            Some(command) if command.len() > EXACT_BYTES => {
                Some("this command is too long to be saved, so it asks every time".to_owned())
            }
            Some(command) if holds_a_secret(command) => Some(
                "this command seems to hold a password or a key, which Forge does not save, so it asks every time"
                    .to_owned(),
            ),
            Some(_) => None,
            None => Some("a rule for one command names Bash or PowerShell".to_owned()),
        };
    }
    if let Some(program) = id.strip_prefix(BASH_PREFIX) {
        if !rule_name(program) || program.len() > PROGRAM_BYTES {
            return Some(format!("`{}` is not a program name", cut(program, 32)));
        }
        let name = [".exe", ".cmd", ".bat", ".com"]
            .iter()
            .find_map(|ending| program.strip_suffix(ending))
            .unwrap_or(program);
        if NEVER_RULED_PROGRAMS.contains(&name) {
            return Some(format!(
                "`{program}` runs any other command, so it asks every time and no rule covers it"
            ));
        }
        return None;
    }
    if let Some(tool) = id.strip_prefix(TOOL_PREFIX) {
        if !rule_name(tool) || id.len() > RULE_KEY_BYTES {
            return Some(format!("`{}` is not a tool name", cut(tool, 48)));
        }
        if tool == PERMISSION_TOOL_ENGINE {
            return Some("Forge's own permission tool is never ruled".to_owned());
        }
        return None;
    }
    Some(format!(
        "`{}` is not an engine permission; they look like bash.git or tool.WebFetch",
        cut(id, 64)
    ))
}

fn secret_name(name: &str) -> bool {
    let name = name
        .rsplit([':', '$', '{'])
        .next()
        .unwrap_or(name)
        .trim_start_matches('-')
        .replace('-', "_")
        .to_ascii_uppercase();
    names_a_secret(&name)
        || ["PASS", "_PWD", "PASSPHRASE", "AUTH"]
            .iter()
            .any(|end| name.ends_with(end))
}

fn holds_a_secret(command: &str) -> bool {
    let plain = |value: &str| !value.is_empty() && !value.starts_with(['$', '-', '%']);
    let lower = command.to_ascii_lowercase();
    if redact_secrets(command) != command
        || lower.contains("authorization:")
        || lower.contains("securestring")
    {
        return true;
    }
    let signed_in_address = lower.split("://").skip(1).any(|rest| {
        let place = rest
            .split(|c: char| c == '/' || c.is_whitespace() || c == '"' || c == '\'')
            .next()
            .unwrap_or_default();
        place.rsplit_once('@').is_some_and(|(who, _)| {
            who.split_once(':')
                .is_some_and(|(_, password)| plain(password))
        })
    });
    if signed_in_address {
        return true;
    }
    let short_password = ["mysql", "mariadb", "sshpass"]
        .iter()
        .any(|program| lower.contains(program));
    let spaced = command.replace(" = ", "=").replace("= ", "=");
    let words: Vec<&str> = spaced
        .split(|c: char| c.is_whitespace() || "\"';&|()`".contains(c))
        .filter(|word| !word.is_empty())
        .collect();
    words.iter().enumerate().any(|(at, word)| {
        let next = words.get(at + 1).copied().unwrap_or_default();
        if let Some((name, value)) = word.split_once('=') {
            return secret_name(name) && plain(if value.is_empty() { next } else { value });
        }
        if let Some(name) = word.strip_suffix(':') {
            return secret_name(name) && plain(next);
        }
        let login = ["-u", "--user", "--proxy-user", "-U"].contains(word)
            && next.split_once(':').is_some_and(|(who, password)| {
                plain(password) && !(who.parse::<u32>().is_ok() && password.parse::<u32>().is_ok())
            });
        login
            || (word.starts_with('-') && secret_name(word) && plain(next))
            || (short_password && word.starts_with("-p"))
    })
}

pub fn command_line(ask: &PermissionAsk) -> String {
    match shell_command(ask) {
        Some(command) => cut(&redact_secrets(command), COMMAND_CHARS),
        None => cut(&ask.tool_name, COMMAND_CHARS),
    }
}

pub fn intent(ask: &PermissionAsk, engine: &str) -> Intent {
    let tool = cut(&ask.tool_name, 64);
    match shell_command(ask) {
        Some(command) => {
            let shown = lines_kept(&redact_secrets(command));
            let mut targets = command_targets(&tool, &shown);
            if let Some(why) = ask.input.get("description").and_then(Value::as_str) {
                targets.push(format!("why: {}", cut(&redact_secrets(why), 160)));
            }
            targets.extend(input_targets(&other_inputs(&ask.input)));
            let one_line = shown.trim_end().replace('\n', " \u{23ce} ");
            Intent {
                what: format!(
                    "{engine} wants to run `{}`",
                    cut(&one_line, WHAT_COMMAND_CHARS)
                ),
                targets,
                undo: None,
            }
        }
        None => Intent {
            what: format!("{engine} wants to use the tool {tool}"),
            targets: input_targets(&ask.input),
            undo: None,
        },
    }
}

fn lines_kept(text: &str) -> String {
    text.replace("\r\n", "\n")
        .chars()
        .map(|c| match c {
            '\n' | '\r' => '\n',
            c if c.is_control() => ' ',
            c => c,
        })
        .collect()
}

fn command_targets(tool: &str, shown: &str) -> Vec<String> {
    let total = shown.chars().count();
    let head: String = shown.chars().take(COMMAND_CHARS).collect();
    let lines = shown.lines().count();
    let mut targets = vec![format!("{tool}: {head}")];
    if total > COMMAND_CHARS {
        targets.push(format!(
            "… (+{} more characters not shown)",
            total - COMMAND_CHARS
        ));
    }
    if lines > CARD_ROWS || total > CARD_ROWS * CARD_ROW_CHARS {
        targets.push(format!(
            "long command: {lines} lines, {total} characters; the card shows {CARD_ROWS} rows, hover for more"
        ));
    }
    targets
}

fn other_inputs(input: &Value) -> Value {
    let fields = input
        .as_object()
        .into_iter()
        .flatten()
        .filter(|(name, value)| {
            !(matches!(name.as_str(), "command" | "description") && value.is_string())
        })
        .map(|(name, value)| (name.clone(), value.clone()))
        .collect();
    Value::Object(fields)
}

fn subject(ask: &PermissionAsk) -> String {
    match shell_command(ask) {
        Some(_) => format!("`{}`", cut(&command_line(ask), 120)),
        None => format!("the tool {}", cut(&ask.tool_name, 64)),
    }
}

pub fn denied_by_user(ask: &PermissionAsk) -> PermissionVerdict {
    PermissionVerdict::deny(format!(
        "The user denied {} in Forge's approval card. Do not retry it; carry on without it, or say in your answer why it is needed.",
        subject(ask)
    ))
}

pub fn expired(ask: &PermissionAsk) -> PermissionVerdict {
    PermissionVerdict::deny(format!(
        "Nobody answered Forge's approval card for {} in time, so it was denied. Ask the user to answer the card when it shows, or to allow it with a standing rule ({PERSON_PAGE}).",
        subject(ask)
    ))
}

pub fn no_window(ask: &PermissionAsk) -> PermissionVerdict {
    PermissionVerdict::deny(format!(
        "No Forge window is open to ask the user about {}, so it was denied. Ask the user to open Forge and try again, or to add a standing rule ({PERSON_PAGE}).",
        subject(ask)
    ))
}

pub fn failed(ask: &PermissionAsk, why: &str) -> PermissionVerdict {
    PermissionVerdict::deny(format!(
        "Forge could not ask the user about {} ({}), so it was denied. Tell the user what you need; they can run it themselves or add a standing rule ({PERSON_PAGE}).",
        subject(ask),
        cut(why, 200)
    ))
}

pub fn self_call() -> PermissionVerdict {
    PermissionVerdict::deny(
        "permission_prompt is called by Claude Code itself to ask the user; agents never call it, and it grants nothing.",
    )
}
