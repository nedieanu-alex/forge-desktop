use serde_json::Value;

use super::engine_permission::PermissionAsk;
use super::ordinary_tools::{self as tools, Runner};
use super::read_only::{self, Word, folded, stays_inside};

const PROTECTED: &[&str] = &[
    ".bash_login",
    ".bash_logout",
    ".bash_profile",
    ".bashrc",
    ".buildkite",
    ".cargo",
    ".circleci",
    ".claude",
    ".claude.json",
    ".codex",
    ".cursor",
    ".devcontainer",
    ".drone.yml",
    ".envrc",
    ".forge",
    ".git",
    ".gitconfig",
    ".github",
    ".gitlab",
    ".gitlab-ci.yml",
    ".gitmodules",
    ".husky",
    ".idea",
    ".lefthook",
    ".mcp.json",
    ".mvn",
    ".npmrc",
    ".pnpmfile.cjs",
    ".pre-commit-config.yaml",
    ".profile",
    ".ripgreprc",
    ".travis.yml",
    ".vscode",
    ".yarn",
    ".yarnrc",
    ".yarnrc.yml",
    ".zlogin",
    ".zprofile",
    ".zshenv",
    ".zshrc",
    "appveyor.yml",
    "azure-pipelines.yml",
    "bitbucket-pipelines.yml",
    "jenkinsfile",
    "lefthook.yml",
    "microsoft.powershell_profile.ps1",
    "profile.ps1",
];
const DOWNLOADS: &[&str] = &[
    ".tool-versions",
    "bunfig.toml",
    "cargo.lock",
    "cargo.toml",
    "cmakelists.txt",
    "conanfile.py",
    "conanfile.txt",
    "deno.json",
    "deno.jsonc",
    "deno.lock",
    "global.json",
    "go.mod",
    "go.sum",
    "go.work",
    "go.work.sum",
    ".mise",
    "mise",
    ".mypy.ini",
    "mypy.ini",
    "nuget.config",
    "package.resolved",
    "package.swift",
    "packages.lock.json",
    "pnpm-lock.yaml",
    "pnpm-workspace.yaml",
    "pyproject.toml",
    "rust-toolchain",
    "rust-toolchain.toml",
    "setup.cfg",
    "vcpkg-configuration.json",
    "vcpkg.json",
];
const DOWNLOAD_ENDINGS: &[&str] = &[
    ".cmake",
    ".projitems",
    ".props",
    ".rsp",
    ".sln",
    ".slnf",
    ".slnx",
    ".targets",
];
const ENVIRONMENT: &[&str] = &[
    "CARGO_TERM_COLOR",
    "CI",
    "DEBUG",
    "FORCE_COLOR",
    "LANG",
    "LC_ALL",
    "NODE_ENV",
    "NO_COLOR",
    "PORT",
    "PYTHONUNBUFFERED",
    "RUST_BACKTRACE",
    "RUST_LOG",
    "TZ",
];
const FOLDER_CHANGERS: &[&str] = &[
    "cd",
    "chdir",
    "popd",
    "pop-location",
    "pushd",
    "push-location",
    "set-location",
    "sl",
];
const COMMAND_FIELDS: &[&str] = &["command", "description", "timeout", "run_in_background"];
const SANDBOX_FIELD: &str = "dangerouslyDisableSandbox";

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Touch {
    Read(String),
    Write(String),
    Path(String),
    Folder(String),
    Tree(String),
    Near(String, &'static str),
    Holds(String, &'static str),
    LocalBin(String),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Shell {
    Bash,
    PowerShell,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Join {
    Start,
    And,
    Or,
    Pipe,
    Other,
}

#[derive(Debug)]
struct Step {
    join: Join,
    words: Vec<Word>,
    writes: Vec<String>,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Typed {
    pub reads: bool,
    pub leaves_a_prompt: bool,
}

pub(super) fn moves_to_git<'a>(commands: impl Iterator<Item = &'a [Word]>) -> bool {
    let (mut moves, mut git) = (false, false);
    for words in commands {
        let Some(program) = words
            .iter()
            .map(|word| word.text.as_str())
            .find(|word| !word.contains('=') && *word != "timeout" && !seconds(word))
        else {
            continue;
        };
        let program = program.to_ascii_lowercase();
        moves |= FOLDER_CHANGERS.contains(&program.as_str());
        git |= program == "git" || program == "git.exe";
    }
    moves && git
}

#[derive(Debug, Default, PartialEq, Eq)]
pub struct Looks {
    pub folders: Vec<String>,
    pub paths: Vec<(String, bool)>,
    pub follows: bool,
    pub git: bool,
}

pub fn looks(line: &str, shell: Shell, base: &str) -> Option<Looks> {
    let steps = match shell {
        Shell::Bash => read_only::commands(line.trim())?,
        Shell::PowerShell => powershell_steps(line.trim())?
            .into_iter()
            .map(|step| step.words)
            .collect(),
    };
    let mut places = vec![folded(base)];
    let mut found = Looks::default();
    for words in steps {
        let Some((program, args)) = words.split_first() else {
            continue;
        };
        found.git |= program.text == "git";
        found.follows |= program.text == "diff";
        for arg in args {
            let text = slashed(&arg.text, shell);
            let value = match text.strip_prefix('-') {
                None => Some(text.as_str()),
                Some(flag) => {
                    found.follows |= follows(&program.text, flag, shell);
                    text.split_once('=')
                        .map(|(_, value)| value)
                        .or_else(|| text.get(2..).filter(|_| !flag.starts_with('-')))
                }
            };
            let Some(value) = value.filter(|value| !value.is_empty()) else {
                continue;
            };
            let expands = arg.globbed || (shell == Shell::PowerShell && globbed(value));
            let paths = resolved(value, &places);
            if program.text == "cd" {
                found.folders.extend(paths.iter().cloned());
                places.extend(paths.iter().cloned());
            }
            found
                .paths
                .extend(paths.into_iter().map(|path| (path, expands)));
        }
    }
    Some(found)
}

fn follows(program: &str, flag: &str, shell: Shell) -> bool {
    if shell == Shell::PowerShell {
        return flag.eq_ignore_ascii_case("recurse");
    }
    match flag.strip_prefix('-') {
        Some(long) => long == "follow" || long.starts_with("der"),
        None => flag.contains(['L', 'R']) || (program == "grep" && flag.contains('S')),
    }
}

pub fn typed(line: &str, shell: Shell, roots: &[String]) -> Typed {
    let line = line.trim();
    if line.is_empty() {
        return Typed {
            reads: true,
            leaves_a_prompt: true,
        };
    }
    let roots: Vec<String> = roots.iter().map(|root| folded(root)).collect();
    let steps = match shell {
        Shell::Bash => read_only::commands(line),
        Shell::PowerShell => powershell_steps(line).and_then(|steps| {
            steps
                .iter()
                .all(|step| step.writes.is_empty())
                .then(|| steps.into_iter().map(|step| step.words).collect())
        }),
    };
    let Some(steps) =
        steps.filter(|steps| !steps.is_empty() && !moves_to_git(steps.iter().map(Vec::as_slice)))
    else {
        return Typed::default();
    };
    let looks = |words: &[Word]| match shell {
        Shell::Bash => read_only::reads(words, &roots),
        Shell::PowerShell => roots.iter().any(|root| {
            tools::powershell_reads(words, root)
                || Runner::new(root, &[]).git_looks_only(&tools::words(words))
        }),
    };
    let reads = steps.iter().all(|words| looks(words));
    Typed {
        reads,
        leaves_a_prompt: reads
            && steps
                .iter()
                .all(|words| !matches!(words[0].text.as_str(), "cd" | "git")),
    }
}

pub fn ordinary(ask: &PermissionAsk, root: &str) -> Option<Vec<Touch>> {
    ordinary_in(ask, root, None)
}

pub fn ordinary_in(ask: &PermissionAsk, root: &str, cwd: Option<&str>) -> Option<Vec<Touch>> {
    let root = folded(root);
    if root.is_empty() {
        return None;
    }
    let text = |field: &str| ask.input.get(field).and_then(Value::as_str);
    let optional = |field: &str| match ask.input.get(field) {
        None | Some(Value::Null) => Some(None),
        Some(Value::String(text)) => Some(Some(text.as_str())),
        Some(_) => None,
    };
    match ask.tool_name.as_str() {
        "Edit" | "MultiEdit" | "Write" => written(text("file_path")?, &[], &root),
        "NotebookEdit" => written(text("notebook_path")?, &[], &root),
        "Read" => Some(vec![read(text("file_path")?, &root)?]),
        "Glob" | "Grep" | "LS" => {
            let mut touched = Vec::new();
            if let Some(path) = optional("path")? {
                touched.push(read(path, &root)?);
            }
            let pattern = if ask.tool_name == "Glob" {
                optional("pattern")?
            } else {
                optional("glob")?
            };
            pattern
                .is_none_or(|pattern| plain(pattern, &root))
                .then_some(touched)
        }
        "Bash" => command(ask, Shell::Bash, &root, cwd),
        "PowerShell" => command(ask, Shell::PowerShell, &root, cwd),
        _ => None,
    }
}

fn names(relative: &str) -> impl Iterator<Item = String> {
    relative.split(['/', '\\']).map(|part| {
        let part = part.split(':').next().unwrap_or_default();
        part.trim_end_matches(['.', ' ']).to_lowercase()
    })
}

pub fn is_protected(relative: &str) -> bool {
    names(relative).any(|part| {
        let short = part
            .split_once('~')
            .is_some_and(|(_, rest)| rest.starts_with(|c: char| c.is_ascii_digit()));
        short || PROTECTED.contains(&part.as_str())
    })
}

pub fn decides_downloads(relative: &str) -> bool {
    names(relative).any(|part| {
        DOWNLOADS.contains(&part.as_str())
            || DOWNLOAD_ENDINGS.iter().any(|end| part.ends_with(end))
            || part
                .rsplit_once('.')
                .is_some_and(|(_, kind)| kind.ends_with("proj"))
            || part.starts_with("package@swift")
            || (part.ends_with(".toml") && part.trim_start_matches('.').starts_with("mise."))
    })
}

pub fn globbed(text: &str) -> bool {
    text.contains(['*', '?', '[', '{', '('])
}

pub fn fits(pattern: &str, name: &str) -> bool {
    if pattern.contains(['{', '(']) {
        return true;
    }
    let letters: Vec<char> = name.chars().collect();
    let mut reached = vec![false; letters.len() + 1];
    reached[0] = true;
    let mut rest = pattern;
    while let Some(first) = rest.chars().next() {
        rest = &rest[first.len_utf8()..];
        if first == '*' {
            let mut open = false;
            for spot in &mut reached {
                open |= *spot;
                *spot = open;
            }
            continue;
        }
        let closed = (first == '[').then(|| rest.split_once(']')).flatten();
        if let Some((_, after)) = closed {
            rest = after;
        }
        let any = first == '?' || closed.is_some();
        for (index, letter) in letters.iter().enumerate().rev() {
            reached[index + 1] = reached[index] && (any || *letter == first);
        }
        reached[0] = false;
    }
    reached[letters.len()]
}

pub(super) fn finds_protected(text: &str) -> bool {
    text.split(['/', '\\'])
        .filter(|part| globbed(part))
        .any(|part| {
            let part = part.to_lowercase();
            let opens = ['{', '(', '[', '@', '+', '!', '?'];
            let choice = part.starts_with(['{', '(', '@', '+', '!']);
            part.trim_start_matches(opens).starts_with('.')
                || (choice
                    && part
                        .split([',', '|', '{', '(', ')', '}'])
                        .any(|name| name.starts_with('.') || PROTECTED.contains(&name)))
                || (!part.starts_with('*')
                    && !part.contains(['{', '('])
                    && PROTECTED.iter().any(|name| fits(&part, name)))
        })
}

pub(super) fn settled(path: &str) -> String {
    let kept: Vec<&str> = path
        .split('/')
        .filter(|part| !part.chars().all(|c| matches!(c, '.' | ' ')))
        .collect();
    let lead = if path.starts_with('/') { "/" } else { "" };
    format!("{lead}{}", kept.join("/"))
}

pub(super) fn resolved(path: &str, places: &[String]) -> Vec<String> {
    let path = folded(path);
    if absolute(&path) {
        return vec![settled(&path)];
    }
    places
        .iter()
        .map(|place| settled(&format!("{place}/{path}")))
        .collect()
}

pub(super) fn under(path: &str, folder: &str) -> bool {
    relative_to(path, folder).is_some()
}

pub(super) fn plain(text: &str, root: &str) -> bool {
    let bytes = text.as_bytes();
    let drive = bytes.get(1) == Some(&b':') && bytes[0].is_ascii_alphabetic();
    let tail = if drive { &text[2..] } else { text };
    let hidden_path = tail.char_indices().any(|(at, c)| {
        matches!(c, ':' | '=' | ',') && tail[at + 1..].starts_with(['/', '\\', '~'])
    });
    !hidden_path
        && !text.chars().any(char::is_control)
        && !text
            .split(['/', '\\', ':', '=', ','])
            .any(|part| part.trim() == "..")
        && stays_inside(text, &[root.to_owned()])
}

fn absolute(path: &str) -> bool {
    let bytes = path.as_bytes();
    let drive =
        bytes.first().is_some_and(u8::is_ascii_alphabetic) && bytes.get(1..3) == Some(b":/");
    if cfg!(windows) {
        drive
    } else {
        path.starts_with('/')
    }
}

pub(super) fn relative_to<'a>(path: &'a str, root: &str) -> Option<&'a str> {
    let rest = path.strip_prefix(root)?;
    if rest.is_empty() {
        return Some("");
    }
    rest.strip_prefix('/')
}

fn read(path: &str, root: &str) -> Option<Touch> {
    plain(path, root).then(|| Touch::Read(folded(path)))
}

pub(super) fn written(path: &str, places: &[String], root: &str) -> Option<Vec<Touch>> {
    if !plain(path, root) || (!cfg!(windows) && path.contains('\\')) {
        return None;
    }
    let paths = resolved(path, places);
    let fine = !paths.is_empty()
        && paths.iter().all(|path| {
            relative_to(path, root).is_some_and(|inside| {
                !inside.is_empty() && !is_protected(inside) && !decides_downloads(inside)
            })
        });
    fine.then(|| paths.into_iter().map(Touch::Write).collect())
}

struct Places {
    now: Vec<String>,
    all: Vec<String>,
    sure: bool,
    began_sure: bool,
}

impl Places {
    fn new(cwd: Option<String>, root: &str) -> Self {
        let sure = cwd.is_some();
        let start = vec![cwd.unwrap_or_else(|| root.to_owned())];
        Places {
            now: start.clone(),
            all: start,
            sure,
            began_sure: sure,
        }
    }

    fn unsettle(&mut self, join: Join) {
        self.now.clone_from(&self.all);
        let kept = self.sure && join == Join::Other;
        self.sure = (kept || self.began_sure) && self.all.len() == 1;
    }

    fn enter(&mut self, target: &str, join: Join, root: &str) -> Option<Vec<Touch>> {
        let places = resolved(target, &self.now);
        for place in &places {
            if relative_to(place, root).is_none_or(is_protected) {
                return None;
            }
            if !self.all.contains(place) {
                self.all.push(place.clone());
            }
        }
        self.sure |= absolute(&folded(target));
        self.now.clone_from(&places);
        if matches!(join, Join::Or | Join::Pipe) {
            self.unsettle(join);
        }
        Some(places.into_iter().map(Touch::Folder).collect())
    }

    fn write(&self, path: &str, root: &str) -> Option<Vec<Touch>> {
        if !self.sure && !absolute(&folded(path)) {
            return None;
        }
        written(path, &self.now, root)
    }
}

fn rearranged(words: &[&str], touched: &[Touch], root: &str) -> Vec<String> {
    let has = |names: &[&str]| words.iter().any(|word| names.contains(word));
    let new_branch = matches!(
        words,
        ["git", "switch", "-c" | "--create", _] | ["git", "checkout", "-b", _]
    );
    if has(&["git"]) && has(&["switch", "checkout", "pop", "apply"]) && !new_branch {
        return vec![root.to_owned()];
    }
    if !has(&["cp", "mv"]) {
        return Vec::new();
    }
    touched
        .iter()
        .filter_map(|touch| match touch {
            Touch::Write(path) | Touch::Path(path) => Some(path.clone()),
            _ => None,
        })
        .collect()
}

fn may_have_moved(touch: &Touch, moved: &[String], places: &Places, git: bool) -> bool {
    let path = match touch {
        Touch::Folder(path) | Touch::Write(path) => path,
        Touch::Path(path) if !git && !places.now.contains(path) => path,
        _ => return false,
    };
    let fixed = path
        .split('/')
        .take_while(|part| !globbed(part))
        .collect::<Vec<_>>()
        .join("/");
    moved
        .iter()
        .any(|place| under(path, place) || (globbed(path) && under(place, &fixed)))
}

fn command(ask: &PermissionAsk, shell: Shell, root: &str, cwd: Option<&str>) -> Option<Vec<Touch>> {
    let fields = ask.input.as_object()?;
    let known = fields.iter().all(|(name, value)| {
        COMMAND_FIELDS.contains(&name.as_str())
            || (name == SANDBOX_FIELD && value == &Value::Bool(false))
    });
    if !known {
        return None;
    }
    let line = fields.get("command")?.as_str()?;
    let steps = match shell {
        Shell::Bash => bash_steps(line)?,
        Shell::PowerShell => powershell_steps(line)?,
    };
    if steps.is_empty() || moves_to_git(steps.iter().map(|step| step.words.as_slice())) {
        return None;
    }
    let mut touched = Vec::new();
    let cwd = cwd.map(folded);
    if cwd
        .as_deref()
        .is_some_and(|here| here.contains("..") || relative_to(here, root).is_none_or(is_protected))
    {
        return None;
    }
    let mut places = Places::new(cwd, root);
    let mut moved: Vec<String> = Vec::new();
    for step in steps {
        if !matches!(step.join, Join::And | Join::Start) {
            places.unsettle(step.join);
        }
        if !read_only::exit_code_is_only_told(&step.words) {
            return None;
        }
        let mut found = Vec::new();
        for target in &step.writes {
            found.extend(places.write(target, root)?);
        }
        let change = tools::words(&step.words);
        let git = change[0] == "git" && step.writes.is_empty();
        if change[0] == "cd" {
            let [_, target] = change.as_slice() else {
                return None;
            };
            let expands = step.words[1].globbed || (shell == Shell::PowerShell && globbed(target));
            if expands || target.starts_with(['-', '+']) || target.is_empty() {
                return None;
            }
            let target = slashed(target, shell);
            read(&target, root)?;
            found.extend(places.enter(&target, step.join, root)?);
        } else {
            found.extend(runs(&step.words, shell, &places, root)?);
        }
        if found
            .iter()
            .any(|touch| may_have_moved(touch, &moved, &places, git))
        {
            return None;
        }
        moved.extend(rearranged(&change, &found, root));
        touched.extend(found);
    }
    Some(touched)
}

pub(super) fn slashed(text: &str, shell: Shell) -> String {
    match shell {
        Shell::Bash => text.to_owned(),
        Shell::PowerShell => text.replace('\\', "/"),
    }
}

fn runs(words: &[Word], shell: Shell, places: &Places, root: &str) -> Option<Vec<Touch>> {
    if shell == Shell::Bash {
        let set = words
            .iter()
            .take_while(|word| environment(&word.text))
            .count();
        let words = &words[set..];
        if let [first, limit, rest @ ..] = words
            && first.text == "timeout"
            && seconds(&limit.text)
            && rest.first().is_some_and(|next| next.text != "timeout")
        {
            return runs(rest, shell, places, root);
        }
        if words.is_empty() {
            return None;
        }
        if set == 0 && read_only::reads(words, &[root.to_owned()]) {
            return Some(looked_at(words, shell, places));
        }
        return worked(words, shell, places, root);
    }
    if tools::powershell_reads(words, root) {
        return Some(looked_at(words, shell, places));
    }
    worked(words, shell, places, root)
}

fn environment(word: &str) -> bool {
    word.split_once('=').is_some_and(|(name, value)| {
        ENVIRONMENT.contains(&name)
            && value.chars().all(|c| {
                c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '-' | ':' | ',' | '=')
            })
    })
}

fn seconds(word: &str) -> bool {
    let digits = word.strip_suffix(['s', 'm']).unwrap_or(word);
    !digits.is_empty() && digits.bytes().all(|b| b.is_ascii_digit())
}

fn looked_at(words: &[Word], shell: Shell, places: &Places) -> Vec<Touch> {
    words[1..]
        .iter()
        .filter(|word| !word.text.starts_with('-') && !word.text.contains('\n'))
        .filter_map(|word| {
            let touch: fn(String) -> Touch = match shell {
                Shell::PowerShell if globbed(&word.text) => Touch::Path,
                Shell::Bash if word.text.contains(['*', '?']) => return None,
                _ => Touch::Read,
            };
            Some((word, touch))
        })
        .flat_map(|(word, touch)| {
            resolved(&slashed(&word.text, shell), &places.now)
                .into_iter()
                .map(touch)
        })
        .collect()
}

fn worked(words: &[Word], shell: Shell, places: &Places, root: &str) -> Option<Vec<Touch>> {
    if words[0].globbed
        || words
            .iter()
            .any(|word| word.may_be_a_flag() || word.may_climb())
    {
        return None;
    }
    let texts: Vec<String> = words
        .iter()
        .map(|word| slashed(&word.text, shell))
        .collect();
    let args: Vec<&str> = texts.iter().map(String::as_str).collect();
    let files = matches!(args[0], "mkdir" | "touch" | "cp" | "mv");
    if files
        && words
            .iter()
            .any(|word| word.globbed || (shell == Shell::PowerShell && globbed(&word.text)))
    {
        return None;
    }
    let now = &places.now;
    match (args[0], shell) {
        ("mkdir", Shell::Bash) => created(&args[1..], &["-p", "-v"], now, root),
        ("mkdir", Shell::PowerShell) => created(&args[1..], &[], now, root),
        ("touch", Shell::Bash) => created(&args[1..], &[], now, root),
        ("cp" | "mv", Shell::Bash) => copied(&args[1..], places, root),
        _ => Runner::new(root, now).run(&args),
    }
}

fn created(args: &[&str], flags: &[&str], places: &[String], root: &str) -> Option<Vec<Touch>> {
    let paths: Vec<&str> = args
        .iter()
        .copied()
        .filter(|arg| !flags.contains(arg))
        .collect();
    if paths.is_empty() {
        return None;
    }
    let mut touched = Vec::new();
    for path in paths {
        if path.starts_with('-') {
            return None;
        }
        touched.extend(written(path, places, root)?);
    }
    Some(touched)
}

fn copied(args: &[&str], places: &Places, root: &str) -> Option<Vec<Touch>> {
    let (flags, paths): (Vec<&str>, Vec<&str>) = args.iter().partition(|arg| arg.starts_with('-'));
    let keeps = flags
        .iter()
        .any(|flag| *flag == "--no-clobber" || (!flag.starts_with("--") && flag.contains('n')));
    let known = flags.iter().all(|flag| {
        *flag == "--no-clobber"
            || (flag.len() > 1 && flag[1..].chars().all(|c| "nrRpv".contains(c)))
    });
    if !keeps || !known || paths.len() < 2 {
        return None;
    }
    let mut touched = Vec::new();
    for path in paths {
        touched.extend(places.write(path, root)?);
    }
    Some(touched)
}

#[derive(Default)]
struct Line {
    steps: Vec<Step>,
    words: Vec<Word>,
    writes: Vec<String>,
    word: Option<Word>,
    redirect: bool,
    join: Option<Join>,
}

impl Line {
    fn end_word(&mut self) -> Option<()> {
        let Some(word) = self.word.take() else {
            return Some(());
        };
        if self.redirect {
            if word.globbed || word.exit_code {
                return None;
            }
            self.redirect = false;
            self.writes.push(word.text);
        } else {
            self.words.push(word);
        }
        Some(())
    }

    fn end_step(&mut self, next: Join) -> Option<()> {
        self.end_word()?;
        if self.words.is_empty() || self.redirect {
            return None;
        }
        self.steps.push(Step {
            join: self.join.replace(next).unwrap_or(Join::Start),
            words: std::mem::take(&mut self.words),
            writes: std::mem::take(&mut self.writes),
        });
        Some(())
    }

    fn end_line(&mut self) -> Option<()> {
        self.end_word()?;
        if self.words.is_empty() && self.writes.is_empty() && !self.redirect {
            return Some(());
        }
        self.end_step(Join::Other)
    }

    fn finish(mut self) -> Option<Vec<Step>> {
        self.end_line()?;
        let open = self
            .join
            .is_some_and(|join| join != Join::Other && join != Join::Start);
        (!open).then_some(self.steps)
    }

    fn separate(&mut self, rest: &str) -> Option<usize> {
        let (join, length) = if rest.starts_with("&&") {
            (Join::And, 2)
        } else if rest.starts_with("||") {
            (Join::Or, 2)
        } else if rest.starts_with('|') {
            (Join::Pipe, 1)
        } else if rest.starts_with(';') && !rest.starts_with(";;") {
            (Join::Other, 1)
        } else {
            return None;
        };
        self.end_step(join)?;
        Some(length)
    }
}

fn silenced(rest: &str, forms: &[&str]) -> Option<usize> {
    let form = forms.iter().find(|form| rest.starts_with(**form))?;
    rest[form.len()..]
        .chars()
        .next()
        .is_none_or(|c| matches!(c, ' ' | '\n' | ';' | '|' | '&'))
        .then_some(form.len())
}

const BASH_SILENT: &[&str] = &[
    "2>&1",
    "2>/dev/null",
    "2> /dev/null",
    "&>/dev/null",
    "&> /dev/null",
    ">/dev/null",
    "> /dev/null",
];
const POWERSHELL_SILENT: &[&str] = &["2>&1", "2>$null", "2> $null", "*> $null", "> $null"];
const HEREDOC: &str = "\"$(cat <<'";

fn bash_steps(line: &str) -> Option<Vec<Step>> {
    let mut out = Line::default();
    let mut rest = line.trim();
    while let Some(c) = rest.chars().next() {
        if out.word.is_none() {
            if let Some(length) = silenced(rest, BASH_SILENT) {
                rest = &rest[length..];
                continue;
            }
            if let Some(length) = redirect(rest) {
                if out.redirect {
                    return None;
                }
                out.redirect = true;
                rest = rest[length..].trim_start_matches([' ', '\t']);
                if rest.starts_with(['&', '|', '(', '>', '<']) {
                    return None;
                }
                continue;
            }
            if let Some((text, length)) = heredoc(rest) {
                out.word = Some(Word {
                    text,
                    ..Word::default()
                });
                rest = &rest[length..];
                continue;
            }
        }
        let mut step = c.len_utf8();
        match c {
            ' ' | '\t' => out.end_word()?,
            '\n' => out.end_line()?,
            '\'' | '"' => {
                let body = &rest[1..];
                let end = body.find(c)?;
                let text = &body[..end];
                if text.contains('\r') {
                    return None;
                }
                out.word.get_or_insert_default().push_quoted(c, text)?;
                step = end + 2;
            }
            ';' | '|' | '&' => step = out.separate(rest)?,
            '*' | '?' | '[' | ']' => {
                let word = out.word.get_or_insert_default();
                word.text.push(c);
                word.globbed = true;
            }
            '~' if parent_mark(out.word.as_ref(), rest) => {
                out.word.get_or_insert_default().text.push(c);
            }
            '=' if out.word.is_none() => return None,
            '$' if rest.starts_with(read_only::EXIT_CODE) => {
                out.word.get_or_insert_default().push_exit_code();
                step = read_only::EXIT_CODE.len();
            }
            '<' | '>' | '$' | '`' | '(' | ')' | '{' | '}' | '\\' | '!' | '#' | '~' => {
                return None;
            }
            c if c.is_control() => return None,
            c => out.word.get_or_insert_default().text.push(c),
        }
        rest = &rest[step..];
    }
    out.finish()
}

fn redirect(rest: &str) -> Option<usize> {
    ["&>>", "&>", "1>>", "2>>", "1>", "2>", ">>", ">"]
        .iter()
        .find(|form| rest.starts_with(**form))
        .map(|form| form.len())
}

fn parent_mark(word: Option<&Word>, rest: &str) -> bool {
    let after = rest[1..].trim_start_matches(|c: char| c.is_ascii_digit());
    word.is_some_and(|word| !word.text.is_empty() && !word.text.contains([':', '=']))
        && after
            .chars()
            .next()
            .is_none_or(|c| matches!(c, ' ' | '\n' | '.' | ';' | '|' | '&'))
}

fn heredoc(rest: &str) -> Option<(String, usize)> {
    let after = rest.strip_prefix(HEREDOC)?;
    let (tag, body) = after.split_once("'\n")?;
    if tag.is_empty() || !tag.bytes().all(|b| b.is_ascii_uppercase()) {
        return None;
    }
    let mut at = 0;
    for line in body.split_inclusive('\n') {
        if line.strip_suffix('\n') == Some(tag) {
            break;
        }
        at += line.len();
    }
    let text = body.get(..at)?;
    let closing = body.get(at + tag.len() + 1..)?;
    let end = closing.trim_start_matches([' ', '\t', '\n']);
    let left = end.strip_prefix(")\"")?;
    let quotes = ['\'', '"', '`', '\\'];
    let runs_on = text.contains(quotes) && (left.contains(quotes) || left.contains(')'));
    if text.contains('\r') || runs_on || !shut_in(text) {
        return None;
    }
    Some((
        text.trim_end_matches('\n').to_owned(),
        rest.len() - left.len(),
    ))
}

fn shut_in(text: &str) -> bool {
    if !text.contains(['(', ')']) {
        return true;
    }
    if text.contains(['\'', '"', '`', '\\', '$', '#']) {
        return false;
    }
    let mut open = 0_u32;
    for c in text.chars() {
        match c {
            '(' => open += 1,
            ')' if open == 0 => return false,
            ')' => open -= 1,
            _ => {}
        }
    }
    open == 0
}

fn powershell_steps(line: &str) -> Option<Vec<Step>> {
    let mut out = Line::default();
    let mut rest = line.trim();
    while let Some(c) = rest.chars().next() {
        if out.word.is_none()
            && let Some(length) = silenced(rest, POWERSHELL_SILENT)
        {
            rest = &rest[length..];
            continue;
        }
        let mut step = c.len_utf8();
        match c {
            ' ' | '\t' => out.end_word()?,
            '\n' => out.end_line()?,
            '\'' | '"' | '@' => {
                if out.word.is_some() || out.words.is_empty() {
                    return None;
                }
                let (text, length) = powershell_text(rest)?;
                let bounded = rest[length..]
                    .chars()
                    .next()
                    .is_none_or(|c| matches!(c, ' ' | '\n' | ';' | '|'));
                if !bounded {
                    return None;
                }
                out.word = Some(Word {
                    text,
                    ..Word::default()
                });
                step = length;
            }
            ';' | '|' | '&' => step = out.separate(rest)?,
            '*' | '?' | '[' | ']' => {
                let word = out.word.get_or_insert_default();
                word.text.push(c);
                word.globbed = true;
            }
            '.' | ':'
                if out
                    .word
                    .as_ref()
                    .is_some_and(|word| word.text.starts_with('-') && !word.text.contains('=')) =>
            {
                return None;
            }
            '<' | '>' | '$' | '`' | '(' | ')' | '{' | '}' | '!' | '#' | '~' | ',' | '%' => {
                return None;
            }
            c if c.is_control() || !c.is_ascii() => return None,
            c => out.word.get_or_insert_default().text.push(c),
        }
        rest = &rest[step..];
    }
    out.finish()
}

fn powershell_text(rest: &str) -> Option<(String, usize)> {
    let (text, length) = if let Some(body) = rest.strip_prefix("@'\n") {
        let end = body.find("\n'@")?;
        (&body[..end], end + 6)
    } else {
        let quote = rest.chars().next().filter(|c| matches!(c, '\'' | '"'))?;
        let body = &rest[1..];
        let end = body.find(quote)?;
        (&body[..end], end + 2)
    };
    let odd = text.is_empty()
        || text.ends_with('\\')
        || text.contains([
            '"', '\r', '\u{2018}', '\u{2019}', '\u{201a}', '\u{201b}', '\u{201c}', '\u{201d}',
            '\u{201e}',
        ])
        || (rest.starts_with('"') && text.contains(['$', '`']));
    (!odd).then(|| (text.to_owned(), length))
}
