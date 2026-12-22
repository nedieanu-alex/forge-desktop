use super::engine_permission::PermissionAsk;
use super::ordinary::{Shell, moves_to_git, typed};

const PLAIN_READERS: &[&str] = &[
    "basename", "cat", "cd", "cut", "df", "dirname", "du", "echo", "grep", "head", "ls", "pwd",
    "readlink", "realpath", "stat", "tail", "tr", "true", "type", "wc", "which",
];
const GIT_READERS: &[&str] = &[
    "blame",
    "describe",
    "diff",
    "log",
    "ls-files",
    "ls-tree",
    "merge-base",
    "rev-list",
    "rev-parse",
    "show",
    "status",
];
const VERSION_PROGRAMS: &[&str] = &[
    "bun", "cargo", "deno", "git", "go", "node", "npm", "pnpm", "python", "python3", "rustc",
    "tsc", "yarn",
];
const FIND_ACTIONS: &[&str] = &["-exec", "-ok", "-delete", "-fprint", "-fls", "-files0"];
const SORT_FLAGS: &str = "bdfghiMnRrVskut0123456789.,:|";

#[derive(Debug, Default)]
pub(super) struct Word {
    pub(super) text: String,
    pub(super) globbed: bool,
}

pub fn is_read_only(ask: &PermissionAsk, roots: &[String]) -> bool {
    if ask.tool_name == "PowerShell" {
        return ask
            .input
            .get("command")
            .and_then(serde_json::Value::as_str)
            .filter(|line| !line.trim().is_empty())
            .is_some_and(|line| typed(line, Shell::PowerShell, roots).reads);
    }
    ask.tool_name == "Bash"
        && ask
            .input
            .get("command")
            .and_then(serde_json::Value::as_str)
            .and_then(commands)
            .is_some_and(|list| {
                let roots: Vec<String> = roots.iter().map(|root| folded(root)).collect();
                !list.is_empty()
                    && !moves_to_git(list.iter().map(Vec::as_slice))
                    && list.iter().all(|words| reads(words, &roots))
            })
}

pub(super) fn commands(line: &str) -> Option<Vec<Vec<Word>>> {
    let mut list = Vec::new();
    let mut words: Vec<Word> = Vec::new();
    let mut word: Option<Word> = None;
    let mut rest = line.trim();
    while let Some(c) = rest.chars().next() {
        if word.is_none()
            && let Some(after) = silenced(rest)
        {
            rest = after;
            continue;
        }
        let mut step = c.len_utf8();
        match c {
            ' ' | '\t' => words.extend(word.take()),
            '\'' | '"' => {
                let body = &rest[1..];
                let end = body.find(c)?;
                let text = &body[..end];
                if text.contains(['\n', '\r']) || (c == '"' && text.contains(['$', '`', '\\', '!']))
                {
                    return None;
                }
                word.get_or_insert_default().text.push_str(text);
                step = end + 2;
            }
            ';' | '|' | '&' => {
                if rest.starts_with("&&") || rest.starts_with("||") {
                    step = 2;
                } else if c == '&' {
                    return None;
                }
                words.extend(word.take());
                if words.is_empty() {
                    return None;
                }
                list.push(std::mem::take(&mut words));
            }
            '*' | '?' | '[' | ']' => {
                let word = word.get_or_insert_default();
                word.text.push(c);
                word.globbed = true;
            }
            '<' | '>' | '$' | '`' | '(' | ')' | '{' | '}' | '\\' | '!' | '#' | '~' => return None,
            c if c.is_control() => return None,
            c => word.get_or_insert_default().text.push(c),
        }
        rest = &rest[step..];
    }
    words.extend(word.take());
    if !words.is_empty() {
        list.push(words);
    }
    Some(list)
}

fn silenced(rest: &str) -> Option<&str> {
    let after = [
        "2>&1",
        "2>/dev/null",
        "2> /dev/null",
        "&>/dev/null",
        ">/dev/null",
        "> /dev/null",
    ]
    .iter()
    .find_map(|form| rest.strip_prefix(form))?;
    after
        .chars()
        .next()
        .is_none_or(|c| matches!(c, ' ' | ';' | '|' | '&'))
        .then_some(after)
}

pub(super) fn reads(words: &[Word], roots: &[String]) -> bool {
    let Some((program, args)) = words.split_first() else {
        return false;
    };
    if program.globbed || !args.iter().all(|arg| stays_inside(&arg.text, roots)) {
        return false;
    }
    let globbed = args.iter().any(|arg| arg.globbed);
    let args: Vec<&str> = args.iter().map(|arg| arg.text.as_str()).collect();
    let name = program.text.as_str();
    if VERSION_PROGRAMS.contains(&name) && args == ["--version"] {
        return true;
    }
    if name == "cd" {
        return matches!(args.as_slice(), [place] if !globbed && !place.is_empty() && !place.starts_with('-'));
    }
    if PLAIN_READERS.contains(&name) {
        return true;
    }
    if globbed {
        return false;
    }
    match name {
        "find" => !args
            .iter()
            .any(|arg| FIND_ACTIONS.iter().any(|action| arg.starts_with(action))),
        "rg" => !args
            .iter()
            .any(|arg| arg.starts_with("--pre") || arg.starts_with("--hostname-bin")),
        "sort" => args
            .iter()
            .filter(|arg| arg.starts_with('-'))
            .all(|arg| arg[1..].chars().all(|c| SORT_FLAGS.contains(c))),
        "uniq" => args.iter().all(|arg| arg.starts_with('-')),
        "sed" => {
            matches!(args.as_slice(), ["-n", script, ..] if prints_lines(script))
                && !args[2..].iter().any(|arg| arg.starts_with('-'))
        }
        "git" => git_reads(&args),
        _ => false,
    }
}

fn prints_lines(script: &str) -> bool {
    script.strip_suffix('p').is_some_and(|range| {
        let mut ends = range.split(',');
        let number = |part: &str| {
            part == "$" || (!part.is_empty() && part.bytes().all(|b| b.is_ascii_digit()))
        };
        ends.next().is_some_and(number) && ends.next().is_none_or(number) && ends.next().is_none()
    })
}

pub(super) fn git_reads(args: &[&str]) -> bool {
    let Some((command, rest)) = args.split_first() else {
        return false;
    };
    match *command {
        "branch" => rest.iter().all(|arg| {
            matches!(
                *arg,
                "-a" | "-r" | "-v" | "-vv" | "--show-current" | "--list"
            )
        }),
        "remote" => matches!(rest, [] | ["-v"]),
        command if GIT_READERS.contains(&command) => !rest.iter().any(|arg| {
            ["--ou", "--ext", "--textc"]
                .iter()
                .any(|bad| arg.starts_with(bad))
        }),
        _ => false,
    }
}

pub(super) fn stays_inside(arg: &str, roots: &[String]) -> bool {
    let path = match (arg.strip_prefix('-'), arg.split_once('=')) {
        (Some(_), Some((_, value))) => value,
        (Some(flag), None) => return !flag.contains(['/', '\\']) && !flag.contains(".."),
        (None, _) => arg,
    };
    if path.split(['/', '\\']).any(|part| part == "..") {
        return false;
    }
    let drive = path.as_bytes().get(1) == Some(&b':')
        && path.as_bytes().first().is_some_and(u8::is_ascii_alphabetic);
    if !drive && !path.starts_with(['/', '~']) {
        return !path.contains('\\');
    }
    let path = folded(path);
    roots.iter().any(|root| {
        path.strip_prefix(root.as_str())
            .is_some_and(|rest| rest.is_empty() || rest.starts_with('/'))
    })
}

pub(super) fn folded(path: &str) -> String {
    let path = path
        .strip_prefix(r"\\?\")
        .unwrap_or(path)
        .replace('\\', "/");
    let bytes = path.as_bytes();
    let spelled = if cfg!(windows) {
        let path = match bytes {
            [b'/', drive, b'/', ..] if drive.is_ascii_alphabetic() => {
                format!("{}:{}", char::from(*drive), &path[2..])
            }
            _ => path,
        };
        path.to_lowercase()
    } else {
        path
    };
    spelled.trim_end_matches('/').to_owned()
}
