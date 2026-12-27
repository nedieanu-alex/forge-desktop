use serde_json::Value;

use super::approval::NEVER_RULED_SETUP;
use super::brain::BRAIN_KEEP;
use super::engine_permission::PermissionAsk;
use super::evidence::EVIDENCE_REA_INSTALL;
use super::health::DATA_MOVE;
use super::planner::PLANNER_CARD_DONE;
use super::plugins::is_dynamic_id;
use super::question::{SESSION_ANSWER, SESSION_QUESTION_SKIP};
use super::repo::REPO_PUSH;
use super::seo::{SEO_SITE_ADD, SEO_SITE_LINK, SEO_SITE_REMOVE};
use super::spec::Class;
use super::themes::THEME_INSTALL;
use super::workflows::{WORKFLOW_ENABLE, WORKFLOW_GATE_DECIDE};

pub const HIS_ADMIN: &[&str] = &[
    DATA_MOVE,
    EVIDENCE_REA_INSTALL,
    PLANNER_CARD_DONE,
    SEO_SITE_ADD,
    SEO_SITE_LINK,
    SEO_SITE_REMOVE,
    SESSION_ANSWER,
    SESSION_QUESTION_SKIP,
    WORKFLOW_ENABLE,
    WORKFLOW_GATE_DECIDE,
];
const CAREFUL_ASKS: &[&str] = &[
    BRAIN_KEEP,
    DATA_MOVE,
    EVIDENCE_REA_INSTALL,
    REPO_PUSH,
    SEO_SITE_REMOVE,
    THEME_INSTALL,
    WORKFLOW_GATE_DECIDE,
];

pub fn careful_covers(action: &str, class: Class) -> bool {
    let stays = match class {
        Class::Read | Class::Write => true,
        Class::External => !is_dynamic_id(action),
        Class::Destructive => false,
        Class::Admin => HIS_ADMIN.contains(&action),
    };
    stays && !CAREFUL_ASKS.contains(&action) && !NEVER_RULED_SETUP.contains(&action)
}

pub const SENDS: &str = "it sends something out";
pub const DELETES: &str = "it deletes for good";
pub const INSTALLS: &str = "it installs or downloads a program";
pub const CONTROLS: &str = "it controls another program or this PC";
pub const SECRETS: &str = "it touches keys or passwords";
pub const OUTSIDE: &str = "it changes files outside every project";
pub const AGENTS: &str = "it changes what agents may do without asking";
pub const UNKNOWN: &str = "Forge cannot tell what it does";

const NESTING: usize = 4;
const WEB: &[&str] = &["http://", "https://"];
const PAGES_IN_CODE: &[&str] = &["process]::start('http", "process]::start(\"http"];
const STARTERS: &[&str] = &["saps", "start", "start-process"];
const BROWSERS: &[&str] = &[
    "brave",
    "brave-browser",
    "chrome",
    "chromium",
    "firefox",
    "google-chrome",
    "microsoft-edge",
    "msedge",
    "opera",
    "vivaldi",
];
const START_VALUES: &[&str] = &["-verb", "-windowstyle", "-workingdirectory"];
const PAGE_OPENERS: &[&str] = &["explorer", "open", "sensible-browser", "xdg-open"];

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Careful {
    Runs,
    Asks(&'static str),
    Deletes(Vec<Doomed>),
    Writes(String),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Doomed {
    pub path: String,
    pub from: Option<String>,
}

const WRAPPERS: &[&str] = &[
    "!",
    "builtin",
    "command",
    "do",
    "elif",
    "else",
    "env",
    "exec",
    "find",
    "foreach",
    "foreach-object",
    "forfiles",
    "if",
    "nice",
    "nohup",
    "setsid",
    "stdbuf",
    "then",
    "time",
    "timeout",
    "until",
    "while",
    "xargs",
    "%",
];
const SHELLS: &[&str] = &[
    "bash",
    "cmd",
    "dash",
    "eval",
    "fish",
    "iex",
    "invoke-expression",
    "powershell",
    "pwsh",
    "sh",
    "wsl",
    "zsh",
];
const RUNNERS: &[&str] = &[
    "deno", "node", "perl", "php", "py", "python", "python3", "ruby",
];
const CONTROL: &[&str] = &[
    "add-type",
    "at",
    "attrib",
    "bcdedit",
    "chown",
    "crontab",
    "defaults",
    "diskpart",
    "doas",
    "explorer",
    "format",
    "icacls",
    "invoke-cimmethod",
    "invoke-command",
    "invoke-item",
    "invoke-wmimethod",
    "icm",
    "ii",
    "kill",
    "killall",
    "launchctl",
    "logoff",
    "mkfs",
    "mount",
    "net",
    "netsh",
    "new-service",
    "new-itemproperty",
    "open",
    "osascript",
    "pkill",
    "reg",
    "regedit",
    "register-scheduledtask",
    "restart-computer",
    "restart-service",
    "runas",
    "saps",
    "sc",
    "schtasks",
    "set-executionpolicy",
    "set-itemproperty",
    "set-service",
    "setx",
    "shutdown",
    "spps",
    "start",
    "start-process",
    "start-service",
    "stop-computer",
    "stop-process",
    "stop-service",
    "su",
    "sudo",
    "systemctl",
    "takeown",
    "taskkill",
    "umount",
    "wmic",
    "xdg-open",
];
const SENDERS: &[&str] = &[
    "aws",
    "az",
    "doctl",
    "flyctl",
    "fly",
    "ftp",
    "gcloud",
    "heroku",
    "kubectl",
    "mail",
    "mailx",
    "nc",
    "ncat",
    "send-mailmessage",
    "sendmail",
    "sftp",
    "scp",
    "ssh",
    "surge",
    "telnet",
    "terraform",
    "twine",
];
const SENDING_VERBS: &[&str] = &[
    "deploy",
    "publish",
    "push",
    "release",
    "unpublish",
    "upload",
];
const PACKAGERS: &[&str] = &[
    "apk",
    "apt",
    "apt-get",
    "brew",
    "bun",
    "cargo",
    "choco",
    "composer",
    "conda",
    "dnf",
    "docker",
    "dotnet",
    "gem",
    "go",
    "npm",
    "pacman",
    "pip",
    "pip3",
    "pipx",
    "playwright",
    "pnpm",
    "poetry",
    "podman",
    "rustup",
    "scoop",
    "uv",
    "winget",
    "yarn",
    "yum",
];
const INSTALLERS: &[&str] = &[
    "add-appxpackage",
    "bunx",
    "install-module",
    "install-package",
    "installer",
    "msiexec",
    "npx",
    "uvx",
];
const INSTALL_VERBS: &[&str] = &[
    "add",
    "ci",
    "dlx",
    "exec",
    "get",
    "i",
    "in",
    "install",
    "pull",
    "sync",
    "tool",
    "toolchain",
    "update",
    "upgrade",
    "workload",
    "x",
];
const REMOVERS: &[&str] = &[
    "clear-content",
    "clear-recyclebin",
    "del",
    "erase",
    "rd",
    "remove-item",
    "ri",
    "rm",
    "rmdir",
    "shred",
    "truncate",
    "unlink",
];
const FETCHERS: &[&str] = &[
    "curl",
    "curl.exe",
    "http",
    "https",
    "invoke-restmethod",
    "invoke-webrequest",
    "irm",
    "iwr",
    "wget",
];
const SENDING_FLAGS: &[&str] = &[
    "--data",
    "--form",
    "--json",
    "--post-data",
    "--post-file",
    "--upload-file",
    "--method",
    "--request",
    "-body",
    "-infile",
    "-method",
    "-form",
];
const GONE_IN_CODE: &[&str] = &[
    "::delete(",
    ".delete(",
    ".rmdir(",
    ".rmtree(",
    ".unlink(",
    "deletefile",
    "drop table",
    "file.delete",
    "fs.rm",
    "os.remove",
    "os.unlink",
    "rimraf",
    "rmdirsync",
    "rmsync",
    "unlinksync",
];
const SENT_IN_CODE: &[&str] = &["requests.post", "requests.put", "smtplib", "sendkeys"];
const SECRET_PLACES: &[&str] = &[
    ".aws/",
    ".env",
    ".git-credentials",
    ".gnupg",
    ".kube/",
    ".netrc",
    ".npmrc",
    ".pypirc",
    ".ssh",
    "auth.json",
    "cmdkey",
    "credentials",
    "get-credential",
    "id_ed25519",
    "id_rsa",
    "keychain",
    "login data",
    "security find-",
    ".pem",
    ".pfx",
];
const AGENT_FOLDERS: &[&str] = &[".claude", ".codex", ".cursor", ".gemini"];
const LOOSENS: &[&str] = &[
    ".claude.json",
    ".claude/hooks",
    ".claude/settings",
    ".codex/",
    ".cursor/",
    ".gemini/",
    ".git/hooks",
    ".mcp.json",
    "opencode.json",
];
const FILE_TOOLS: &[&str] = &["Edit", "MultiEdit", "NotebookEdit", "Write"];
const FREE_TOOLS: &[&str] = &[
    "Agent",
    "BashOutput",
    "ExitPlanMode",
    "Glob",
    "Grep",
    "KillShell",
    "LS",
    "NotebookRead",
    "Read",
    "Skill",
    "SlashCommand",
    "Task",
    "TaskOutput",
    "TodoWrite",
    "ToolSearch",
    "WebFetch",
    "WebSearch",
];

#[derive(Debug, Clone, Default)]
struct Bit {
    text: String,
    quoted: bool,
}

#[derive(Debug, Default)]
struct Said {
    bits: Vec<Bit>,
    piped: bool,
}

pub fn careful(ask: &PermissionAsk) -> Careful {
    let tool = ask.tool_name.as_str();
    if matches!(tool, "Bash" | "PowerShell") {
        return match ask.input.get("command").and_then(Value::as_str) {
            Some(line) => careful_line(line),
            None => Careful::Asks(UNKNOWN),
        };
    }
    let path = ["file_path", "notebook_path", "path"]
        .iter()
        .find_map(|key| ask.input.get(key).and_then(Value::as_str));
    if path.is_some_and(names_a_key_file) {
        return Careful::Asks(SECRETS);
    }
    if FILE_TOOLS.contains(&tool) {
        return match path {
            Some(path) if loosens_agents(path) => Careful::Asks(AGENTS),
            Some(path) => Careful::Writes(path.to_owned()),
            None => Careful::Asks(UNKNOWN),
        };
    }
    if FREE_TOOLS.contains(&tool) {
        return Careful::Runs;
    }
    Careful::Asks(UNKNOWN)
}

pub fn careful_line(line: &str) -> Careful {
    let mut found = Found::default();
    found.line(line, 0);
    match found {
        Found {
            asks: Some(why), ..
        } => Careful::Asks(why),
        Found { doomed, .. } if !doomed.is_empty() => Careful::Deletes(doomed),
        _ => Careful::Runs,
    }
}

/// The line shows a web address in the person's own browser. A headless run shows nothing.
pub fn opens_a_page(line: &str) -> bool {
    shows_a_page(line, 0)
}

fn shows_a_page(line: &str, depth: usize) -> bool {
    let line = without_written_text(line);
    let low = line.to_ascii_lowercase();
    if depth > NESTING || !WEB.iter().any(|mark| low.contains(mark)) {
        return false;
    }
    if PAGES_IN_CODE.iter().any(|mark| low.contains(mark)) {
        return true;
    }
    let Some(commands) = commands(&line) else {
        return false;
    };
    commands.iter().any(|said| {
        let words = after_settings(&said.bits);
        let Some(program) = words.first().map(program_of) else {
            return false;
        };
        if SHELLS.contains(&program.as_str()) {
            let inner: Vec<&str> = words[1..]
                .iter()
                .map(|word| word.text.as_str())
                .filter(|word| !word.starts_with(['-', '/']))
                .collect();
            return shows_a_page(&inner.join(" "), depth + 1);
        }
        let last = if WRAPPERS.contains(&program.as_str()) {
            words.len()
        } else {
            1
        };
        (0..last).any(|at| {
            let rest = &words[at + 1..];
            let named = |marks: &[&str]| {
                rest.iter().any(|word| {
                    let word = word.text.to_ascii_lowercase();
                    marks.iter().any(|mark| word.contains(mark))
                })
            };
            let program = program_of(&words[at]);
            let program = program.as_str();
            let shows = if STARTERS.contains(&program) {
                starts_a_browser(rest)
            } else if program == "py" || program.starts_with("python") {
                named(&["webbrowser"])
            } else {
                PAGE_OPENERS.contains(&program) || BROWSERS.contains(&program)
            };
            shows && named(WEB) && !named(&["--headless"])
        })
    })
}

/// What `start` starts: an address or a browser, after its options and a window title.
fn starts_a_browser(words: &[Bit]) -> bool {
    let mut value = false;
    let mut started = words.iter().filter(|word| {
        let low = word.text.to_ascii_lowercase();
        let of_option = std::mem::replace(&mut value, START_VALUES.contains(&low.as_str()));
        !of_option && !low.starts_with(['-', '/'])
    });
    let shows = |word: &Bit| {
        let low = word.text.to_ascii_lowercase();
        WEB.iter().any(|mark| low.starts_with(mark))
            || BROWSERS.contains(&program_of(word).as_str())
    };
    match started.next() {
        Some(first) if shows(first) => true,
        Some(title) if title.quoted && (title.text.is_empty() || title.text.contains(' ')) => {
            started.next().is_some_and(shows)
        }
        _ => false,
    }
}

pub fn loosens_agents(text: &str) -> bool {
    let text = text.to_ascii_lowercase().replace('\\', "/");
    let parts: Vec<&str> = text
        .split('/')
        .map(|part| part.trim_end_matches(['.', ' ', '"', '\'']))
        .filter(|part| !part.is_empty())
        .collect();
    let text = parts.join("/");
    LOOSENS.iter().any(|place| text.contains(place))
}

fn names_a_key_file(text: &str) -> bool {
    let text = text.to_ascii_lowercase().replace('\\', "/");
    SECRET_PLACES.iter().any(|place| {
        text.match_indices(place).any(|(at, _)| {
            let rest = &text[at + place.len()..];
            *place != ".env"
                || !rest.starts_with(|c: char| c.is_alphanumeric() || c == '_')
                    && !rest.starts_with(".example")
                    && !rest.starts_with(".sample")
        })
    })
}

#[derive(Debug, Default)]
struct Found {
    asks: Option<&'static str>,
    doomed: Vec<Doomed>,
    from: Option<String>,
    lost: bool,
}

impl Found {
    fn ask(&mut self, why: &'static str) {
        self.asks.get_or_insert(why);
    }

    fn line(&mut self, line: &str, depth: usize) {
        if depth > NESTING {
            return self.ask(UNKNOWN);
        }
        let line = without_written_text(line);
        if names_a_key_file(&line) {
            self.ask(SECRETS);
        }
        if loosens_agents(&line) {
            self.ask(AGENTS);
        }
        let low = line.to_ascii_lowercase();
        if GONE_IN_CODE.iter().any(|mark| low.contains(mark)) {
            self.ask(DELETES);
        }
        if SENT_IN_CODE.iter().any(|mark| low.contains(mark)) {
            self.ask(SENDS);
        }
        let Some(commands) = commands(&line) else {
            return self.ask(UNKNOWN);
        };
        let mut fetched = false;
        for said in &commands {
            for bit in said.bits.iter().filter(|bit| bit.quoted) {
                if bit.text.contains("$(") || bit.text.contains('`') {
                    self.line(
                        &bit.text.replace("$(", "\n").replace([')', '`'], "\n"),
                        depth + 1,
                    );
                }
            }
            let words = after_settings(&said.bits);
            let Some(program) = words
                .first()
                .filter(|word| !(word.quoted && word.text.contains(' ')))
                .map(program_of)
            else {
                continue;
            };
            let runs_text =
                SHELLS.contains(&program.as_str()) || RUNNERS.contains(&program.as_str());
            if fetched && said.piped && runs_text {
                self.ask(INSTALLS);
            }
            fetched = (fetched && said.piped) || FETCHERS.contains(&program.as_str());
            if WRAPPERS.contains(&program.as_str()) {
                if program == "find" && words.iter().any(|word| word.text == "-delete") {
                    self.ask(DELETES);
                }
                for at in 1..words.len() {
                    let unknown_word = at > 1 && words[at].text.contains('$');
                    if !unknown_word && self.judge(&words[at..], depth, true) {
                        break;
                    }
                }
            } else {
                self.judge(words, depth, false);
            }
        }
    }

    fn judge(&mut self, words: &[Bit], depth: usize, wrapped: bool) -> bool {
        let Some(program) = words.first().map(program_of) else {
            return false;
        };
        let program = program.as_str();
        let args: Vec<&str> = words[1..].iter().map(|word| word.text.as_str()).collect();
        let verb = args
            .iter()
            .find(|arg| !arg.starts_with('-'))
            .map(|arg| arg.to_ascii_lowercase())
            .unwrap_or_default();
        let verb = verb.as_str();
        let has = |flags: &[&str]| args.iter().any(|arg| flags.contains(arg));
        if program.contains('$') {
            self.ask(UNKNOWN);
        } else if SHELLS.contains(&program) {
            self.inner(&words[1..], depth);
        } else if CONTROL.contains(&program) {
            self.ask(CONTROLS);
        } else if SENDERS.contains(&program) {
            self.ask(SENDS);
        } else if INSTALLERS.contains(&program) {
            self.ask(INSTALLS);
        } else if matches!(program, "cd" | "chdir" | "set-location" | "pushd" | "sl") {
            self.moved(&args);
        } else if REMOVERS.contains(&program) {
            self.removes(&words[1..], wrapped);
        } else if program == "git" {
            self.git(&args);
        } else if program == "gh" || program == "glab" {
            let reads = ["checks", "diff", "list", "status", "view"];
            if !args.iter().any(|arg| reads.contains(arg)) {
                self.ask(SENDS);
            }
        } else if FETCHERS.contains(&program) {
            self.fetches(&args);
        } else if program == "rsync" && args.iter().any(|arg| arg.contains(':')) {
            self.ask(SENDS);
        } else if PACKAGERS.contains(&program) {
            if SENDING_VERBS.contains(&verb) {
                self.ask(SENDS);
            } else if INSTALL_VERBS.contains(&verb)
                || (program == "yarn" && verb.is_empty())
                || (matches!(program, "uv" | "dotnet" | "docker")
                    && args.iter().any(|arg| matches!(*arg, "install" | "add")))
            {
                self.ask(INSTALLS);
            } else if matches!(program, "docker" | "podman")
                && args
                    .iter()
                    .any(|arg| matches!(*arg, "rm" | "rmi" | "prune" | "down"))
            {
                self.ask(DELETES);
            }
        } else if SENDING_VERBS.contains(&verb)
            && matches!(
                program,
                "eas"
                    | "expo"
                    | "firebase"
                    | "netlify"
                    | "railway"
                    | "render"
                    | "vercel"
                    | "wrangler"
            )
            || program == "vercel" && !has(&["dev", "build"])
        {
            self.ask(SENDS);
        } else {
            return false;
        }
        true
    }

    fn inner(&mut self, rest: &[Bit], depth: usize) {
        let code: Vec<&Bit> = rest
            .iter()
            .filter(|word| !(word.text.starts_with('-') || is_slash_flag(&word.text)))
            .collect();
        let quoted = code.iter().any(|word| word.quoted);
        let runs = rest.iter().any(|word| {
            let flag = word.text.to_ascii_lowercase();
            is_slash_flag(&flag) || (flag.starts_with('-') && flag.contains('c'))
        });
        if rest
            .iter()
            .any(|word| word.text.to_ascii_lowercase().starts_with("-enc"))
        {
            self.ask(UNKNOWN);
        }
        if runs || quoted {
            let text: Vec<&str> = code.iter().map(|word| word.text.as_str()).collect();
            self.line(&text.join(" "), depth + 1);
        }
    }

    fn moved(&mut self, args: &[&str]) {
        let into = |to: &&str| {
            to.split(['/', '\\'])
                .any(|part| AGENT_FOLDERS.contains(&part))
        };
        if args.iter().any(into) {
            self.ask(AGENTS);
        }
        match args.iter().find(|arg| !arg.starts_with('-')) {
            Some(to) if !to.contains(['$', '*', '%', '~']) => {
                self.from = Some(match self.from.take().filter(|_| !absolute(to)) {
                    Some(from) => format!("{from}/{to}"),
                    None => (*to).to_owned(),
                });
            }
            _ => self.lost = true,
        }
    }

    fn removes(&mut self, args: &[Bit], wrapped: bool) {
        let targets: Vec<&Bit> = args
            .iter()
            .filter(|arg| {
                let text = &arg.text;
                !text.starts_with('-')
                    && !is_slash_flag(text)
                    && !text.starts_with("2>")
                    && !matches!(
                        text.to_ascii_lowercase().as_str(),
                        "silentlycontinue" | "ignore"
                    )
            })
            .collect();
        let plain = |bit: &&Bit| {
            !bit.text.is_empty()
                && !bit
                    .text
                    .contains(['$', '%', '*', '?', '[', '{', '`', '~', ','])
        };
        if wrapped || self.lost || targets.is_empty() || !targets.iter().all(plain) {
            return self.ask(DELETES);
        }
        for target in targets {
            self.doomed.push(Doomed {
                path: target.text.clone(),
                from: self.from.clone(),
            });
        }
    }

    fn git(&mut self, args: &[&str]) {
        let mut rest = args.iter().peekable();
        while let Some(arg) = rest.peek() {
            if !arg.starts_with('-') {
                break;
            }
            let valued = matches!(**arg, "-C" | "-c" | "--git-dir" | "--work-tree");
            rest.next();
            if valued {
                rest.next();
            }
        }
        let verb = rest.next().copied().unwrap_or_default();
        let rest: Vec<&str> = rest.copied().collect();
        let has = |wanted: &[&str]| rest.iter().any(|arg| wanted.contains(arg));
        match verb {
            "push" | "send-email" | "request-pull" => self.ask(SENDS),
            "clean" | "filter-branch" | "filter-repo" | "gc" | "prune" | "restore" | "rm" => {
                self.ask(DELETES);
            }
            "reset" if has(&["--hard", "--merge", "--keep"]) => self.ask(DELETES),
            "checkout" | "switch" if has(&["--", ".", "-f", "--force", "--discard-changes"]) => {
                self.ask(DELETES);
            }
            "branch" | "tag" if has(&["-d", "-D", "--delete"]) => self.ask(DELETES),
            "stash" if has(&["drop", "clear"]) => self.ask(DELETES),
            "worktree" if has(&["remove", "prune"]) => self.ask(DELETES),
            "reflog" if has(&["delete", "expire"]) => self.ask(DELETES),
            "config" if has(&["--global", "--system"]) => self.ask(CONTROLS),
            "credential" => self.ask(SECRETS),
            _ => {}
        }
    }

    fn fetches(&mut self, args: &[&str]) {
        let here = args.iter().any(|arg| {
            let arg = arg.to_ascii_lowercase();
            let host = arg.split_once("://").map_or(arg.as_str(), |(_, rest)| rest);
            ["localhost", "127.0.0.1", "[::1]"].iter().any(|own| {
                host.strip_prefix(own)
                    .is_some_and(|rest| rest.is_empty() || rest.starts_with([':', '/']))
            })
        });
        let sends = args.iter().any(|arg| {
            let low = arg.to_ascii_lowercase();
            SENDING_FLAGS.iter().any(|flag| low.starts_with(flag))
                || (!arg.starts_with("--")
                    && ["-d", "-F", "-T", "-X"]
                        .iter()
                        .any(|flag| arg.starts_with(flag)))
        });
        if sends && !here {
            self.ask(SENDS);
        }
    }
}

fn is_slash_flag(text: &str) -> bool {
    text.len() == 2 && text.starts_with('/') && text.as_bytes()[1].is_ascii_alphabetic()
}

pub fn absolute(path: &str) -> bool {
    path.starts_with(['/', '\\']) || path.as_bytes().get(1) == Some(&b':')
}

fn program_of(bit: &Bit) -> String {
    let low = bit.text.to_ascii_lowercase();
    let name = low.rsplit(['/', '\\']).next().unwrap_or(&low);
    [".exe", ".cmd", ".bat"]
        .iter()
        .find_map(|end| name.strip_suffix(end))
        .unwrap_or(name)
        .to_owned()
}

fn after_settings(bits: &[Bit]) -> &[Bit] {
    if let [name, sign, rest @ ..] = bits
        && name.text.starts_with('$')
        && matches!(sign.text.as_str(), "=" | "+=")
    {
        return rest;
    }
    let sets = |bit: &Bit| {
        bit.text == "&"
            || bit.text.split_once('=').is_some_and(|(name, _)| {
                !name.is_empty()
                    && name
                        .bytes()
                        .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'$' | b':'))
            })
    };
    let first = bits.iter().position(|bit| !sets(bit)).unwrap_or(bits.len());
    &bits[first..]
}

fn without_written_text(line: &str) -> String {
    let mut out = String::with_capacity(line.len());
    let mut lines = line.split_inclusive('\n');
    while let Some(row) = lines.next() {
        let tag = row.find("<<").filter(|at| !row[*at..].starts_with("<<<"));
        out.push_str(row);
        let Some(at) = tag else { continue };
        let tag: String = row[at + 2..]
            .trim_start_matches(['-', ' '])
            .chars()
            .filter(|c| !matches!(c, '\'' | '"'))
            .take_while(|c| c.is_alphanumeric() || *c == '_')
            .collect();
        let command = row[..at]
            .rsplit([';', '|', '&', '('])
            .next()
            .unwrap_or_default();
        let written = command
            .split_whitespace()
            .next()
            .is_some_and(|program| matches!(program, "cat" | "tee"))
            && !row[at..].contains('|');
        for body in lines.by_ref() {
            if body.trim() == tag {
                break;
            }
            if !written {
                out.push_str(body);
            }
        }
    }
    out
}

fn commands(line: &str) -> Option<Vec<Said>> {
    let mut all = Vec::new();
    let mut said = Said::default();
    let mut word: Option<Bit> = None;
    let mut chars = line.chars().peekable();
    let end = |said: &mut Said, word: &mut Option<Bit>| {
        if let Some(bit) = word.take() {
            said.bits.push(bit);
        }
    };
    while let Some(c) = chars.next() {
        match c {
            '\'' | '"' => {
                let bit = word.get_or_insert_default();
                bit.quoted = true;
                loop {
                    match chars.next()? {
                        '\\' if c == '"' && matches!(chars.peek(), Some('"' | '$' | '`')) => {
                            bit.text.push(chars.next()?);
                        }
                        close if close == c => break,
                        inner => bit.text.push(inner),
                    }
                }
            }
            '\\' if matches!(
                chars.peek(),
                Some(' ' | '"' | '\'' | ';' | '(' | ')' | '\n')
            ) =>
            {
                let next = chars.next()?;
                if next != '\n' {
                    word.get_or_insert_default().text.push(next);
                }
            }
            ' ' | '\t' | '\r' => end(&mut said, &mut word),
            '&' if word.as_ref().is_some_and(|bit| bit.text.ends_with('>')) => {
                word.get_or_insert_default().text.push(c);
            }
            ';' | '|' | '&' | '\n' | '(' | ')' | '{' | '}' | '`' => {
                let variable = c == '{' && word.as_ref().is_some_and(|bit| bit.text.ends_with('$'));
                if variable {
                    let bit = word.get_or_insert_default();
                    bit.text.push(c);
                    for inner in chars.by_ref() {
                        bit.text.push(inner);
                        if inner == '}' {
                            break;
                        }
                    }
                    continue;
                }
                end(&mut said, &mut word);
                let piped = c == '|' && chars.peek() != Some(&'|');
                all.push(std::mem::take(&mut said));
                said.piped = piped;
            }
            c => word.get_or_insert_default().text.push(c),
        }
    }
    end(&mut said, &mut word);
    all.push(said);
    all.retain(|said| !said.bits.is_empty());
    Some(all)
}
