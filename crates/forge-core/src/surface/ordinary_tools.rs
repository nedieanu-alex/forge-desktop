use std::cell::RefCell;

use super::ordinary::{
    Touch, finds_protected, globbed, is_protected, plain, relative_to, resolved, settled, written,
};
use super::read_only::{Word, folded, git_reads};

const SCRIPT_STEMS: &[&str] = &[
    "bench",
    "build",
    "check",
    "checks",
    "compile",
    "coverage",
    "dev",
    "develop",
    "e2e",
    "eslint",
    "fmt",
    "format",
    "jest",
    "lint",
    "prettier",
    "preview",
    "serve",
    "server",
    "start",
    "storybook",
    "test",
    "tests",
    "tsc",
    "type",
    "typecheck",
    "types",
    "typings",
    "unit",
    "validate",
    "verify",
    "vitest",
    "watch",
];
const SCRIPT_PARTS: &[&str] = &[
    "all",
    "android",
    "api",
    "app",
    "apps",
    "assets",
    "backend",
    "browser",
    "changed",
    "ci",
    "cjs",
    "client",
    "component",
    "components",
    "core",
    "css",
    "debug",
    "desktop",
    "development",
    "docs",
    "emit",
    "esm",
    "fast",
    "fix",
    "frontend",
    "full",
    "functional",
    "integration",
    "ios",
    "js",
    "lib",
    "libs",
    "linux",
    "local",
    "mac",
    "main",
    "mobile",
    "no",
    "node",
    "only",
    "packages",
    "python",
    "quick",
    "quiet",
    "renderer",
    "rust",
    "smoke",
    "snapshot",
    "staged",
    "strict",
    "styles",
    "ts",
    "tsx",
    "ui",
    "update",
    "web",
    "win",
    "write",
];
const SCRIPT: Args = Args {
    flags: &[
        "--bail",
        "--check",
        "--ci",
        "--coverage",
        "--fix",
        "--headed",
        "--if-present",
        "--noEmit",
        "--no-coverage",
        "--passWithNoTests",
        "--quiet",
        "--run",
        "--runInBand",
        "--silent",
        "--strictPort",
        "--update",
        "--verbose",
        "--watch",
        "--watchAll",
        "--workspaces",
        "--write",
        "-i",
        "-u",
        "-w",
    ],
    valued: &[
        "--bail",
        "--grep",
        "--max-warnings",
        "--maxWorkers",
        "--mode",
        "--port",
        "--project",
        "--reporter",
        "--retries",
        "--testNamePattern",
        "--testPathPattern",
        "--testPathPatterns",
        "--testTimeout",
        "--workers",
        "--workspace",
        "-g",
        "-p",
        "-t",
    ],
};
const CARGO: Args = Args {
    flags: &[
        "--all",
        "--all-features",
        "--all-targets",
        "--benches",
        "--bins",
        "--doc",
        "--examples",
        "--frozen",
        "--keep-going",
        "--lib",
        "--locked",
        "--no-capture",
        "--no-default-features",
        "--no-deps",
        "--no-fail-fast",
        "--no-run",
        "--offline",
        "--quiet",
        "--release",
        "--tests",
        "--verbose",
        "--workspace",
        "-q",
        "-r",
        "-v",
        "-vv",
    ],
    valued: &[
        "--bench",
        "--bin",
        "--color",
        "--example",
        "--exclude",
        "--features",
        "--filter-expr",
        "--jobs",
        "--manifest-path",
        "--message-format",
        "--package",
        "--profile",
        "--test",
        "--test-threads",
        "-E",
        "-F",
        "-j",
        "-p",
    ],
};
const TEST_BINARY: Args = Args {
    flags: &[
        "--exact",
        "--ignored",
        "--include-ignored",
        "--nocapture",
        "--no-capture",
        "--quiet",
        "--show-output",
        "-q",
    ],
    valued: &["--skip", "--test-threads"],
};
const PYTEST: Args = Args {
    flags: &[
        "--co",
        "--collect-only",
        "--cov",
        "--disable-warnings",
        "--exitfirst",
        "--failed-first",
        "--ff",
        "--last-failed",
        "--lf",
        "--no-cov",
        "--no-header",
        "--quiet",
        "--stepwise",
        "--strict-markers",
        "--sw",
        "--verbose",
        "-l",
        "-q",
        "-qq",
        "-rA",
        "-ra",
        "-rf",
        "-rs",
        "-s",
        "-v",
        "-vv",
        "-vvv",
        "-x",
        "-xvs",
        "-xq",
    ],
    valued: &[
        "--cov",
        "--cov-report",
        "--durations",
        "--maxfail",
        "--tb",
        "--timeout",
        "-k",
        "-m",
        "-n",
    ],
};
const GO: Args = Args {
    flags: &["-benchmem", "-cover", "-failfast", "-race", "-short", "-v"],
    valued: &[
        "-bench",
        "-count",
        "-cpu",
        "-p",
        "-parallel",
        "-run",
        "-tags",
        "-timeout",
    ],
};
const TEXT_FLAGS: &[&str] = &[
    "--filter-expr",
    "--grep",
    "--message-format",
    "--skip",
    "--test-name-pattern",
    "--testNamePattern",
    "--testPathPattern",
    "--testPathPatterns",
    "-E",
    "-R",
    "-bench",
    "-g",
    "-k",
    "-run",
    "-t",
];
const FOLDER_FLAGS: &[&str] = &["--cwd", "--dir", "--prefix", "-C"];
const FOLLOW_LINKS: &[&str] = &["biome", "isort", "stylelint"];
const RUN_NAMES: &[&str] = &["--bin", "--example", "--package", "-p"];
const NO_ARGS: Args = Args {
    flags: &[],
    valued: &[],
};

struct Args {
    flags: &'static [&'static str],
    valued: &'static [&'static str],
}

impl Args {
    const fn new(flags: &'static [&'static str], valued: &'static [&'static str]) -> Self {
        Args { flags, valued }
    }
}

struct Tool {
    name: &'static str,
    subs: &'static [&'static str],
    args: Args,
}

const fn tool(
    name: &'static str,
    subs: &'static [&'static str],
    flags: &'static [&'static str],
    valued: &'static [&'static str],
) -> Tool {
    Tool {
        name,
        subs,
        args: Args { flags, valued },
    }
}

const TSC_FLAGS: &[&str] = &[
    "--build",
    "--emitDeclarationOnly",
    "--force",
    "--incremental",
    "--listFiles",
    "--noEmit",
    "--pretty",
    "--skipLibCheck",
    "--strict",
    "--verbose",
    "--watch",
    "-b",
    "-w",
];
const TSC_VALUED: &[&str] = &["--pretty", "--project", "-p"];
const JS_TOOLS: &[Tool] = &[
    tool("tsc", &[], TSC_FLAGS, TSC_VALUED),
    tool("vue-tsc", &[], TSC_FLAGS, TSC_VALUED),
    tool(
        "eslint",
        &[],
        &["--cache", "--fix", "--no-cache", "--quiet"],
        &["--ext", "--max-warnings"],
    ),
    tool(
        "prettier",
        &[],
        &[
            "--cache",
            "--check",
            "--ignore-unknown",
            "--list-different",
            "--write",
            "-c",
            "-l",
            "-u",
            "-w",
        ],
        &["--log-level"],
    ),
    tool(
        "stylelint",
        &[],
        &["--cache", "--fix", "--quiet"],
        &["--max-warnings"],
    ),
    tool(
        "biome",
        &["check", "ci", "format", "lint"],
        &["--fix", "--write"],
        &["--max-diagnostics"],
    ),
    tool("vitest", &[], SCRIPT.flags, SCRIPT.valued),
    tool("jest", &[], SCRIPT.flags, SCRIPT.valued),
    tool("mocha", &[], SCRIPT.flags, SCRIPT.valued),
    tool("playwright", &["test"], SCRIPT.flags, SCRIPT.valued),
    tool(
        "vite",
        &["build", "dev", "preview"],
        &["--strictPort", "--watch"],
        &["--mode", "--port"],
    ),
    tool("astro", &["build", "dev", "preview"], &[], &["--port"]),
    tool("svelte-check", &[], &[], &["--threshold", "--tsconfig"]),
];
const PYTHON_TOOLS: &[Tool] = &[
    tool("pytest", &[], PYTEST.flags, PYTEST.valued),
    tool(
        "ruff",
        &["check", "format"],
        &["--check", "--diff", "--fix", "--show-fixes", "--watch"],
        &["--ignore", "--line-length", "--output-format", "--select"],
    ),
    tool(
        "black",
        &[],
        &["--check", "--diff", "--quiet", "-q"],
        &["--line-length", "--target-version", "-l", "-t"],
    ),
    tool(
        "isort",
        &[],
        &["--check", "--check-only", "--diff"],
        &["--profile"],
    ),
    tool("mypy", &[], &["--strict"], &["--package", "-m", "-p"]),
    tool(
        "flake8",
        &[],
        &["--count"],
        &["--max-line-length", "--select"],
    ),
];
const OTHER_TOOLS: &[Tool] = &[
    tool(
        "rustfmt",
        &[],
        &["--check", "--quiet", "-q"],
        &["--edition"],
    ),
    tool("gofmt", &[], &["-d", "-l", "-s", "-w"], &[]),
    tool("deno", &["fmt", "lint"], &["--check", "--fix"], &[]),
    tool(
        "dotnet",
        &["build", "format", "test"],
        &[
            "--no-build",
            "--no-restore",
            "--nologo",
            "--verify-no-changes",
        ],
        &["--configuration", "--filter", "--verbosity", "-c", "-v"],
    ),
    tool(
        "swift",
        &["build", "test"],
        &["--parallel"],
        &["--configuration", "--filter", "-c"],
    ),
    tool(
        "ctest",
        &[],
        &["--output-on-failure", "-V"],
        &["--parallel", "--test-dir", "-C", "-R", "-j"],
    ),
];
const BATCH_RUNNERS: &[&str] = &["npm", "npx", "pnpm", "yarn", "bun", "bunx"];
const BATCH_MARKS: [char; 7] = ['&', '|', '<', '>', '^', '%', '"'];
const PYTHON_MODULES: &[&str] = &["black", "flake8", "isort", "mypy", "pytest", "ruff"];
const PYTHONS: &[&str] = &["py", "python", "python3"];
const VENV: &[&str] = &[".venv/bin/", ".venv/scripts/", "venv/bin/", "venv/scripts/"];
const POWERSHELL_READERS: &[&str] = &[
    "cat",
    "dir",
    "echo",
    "fl",
    "format-list",
    "format-table",
    "ft",
    "gc",
    "gci",
    "get-childitem",
    "get-command",
    "get-content",
    "get-item",
    "get-location",
    "gi",
    "ls",
    "measure",
    "measure-object",
    "out-null",
    "out-string",
    "pwd",
    "resolve-path",
    "select",
    "select-object",
    "select-string",
    "sls",
    "sort",
    "sort-object",
    "test-path",
    "type",
    "write-host",
    "write-output",
];
const POWERSHELL_FLAGS: &[&str] = &[
    "-allmatches",
    "-autosize",
    "-casesensitive",
    "-character",
    "-context",
    "-depth",
    "-descending",
    "-directory",
    "-encoding",
    "-exclude",
    "-expandproperty",
    "-file",
    "-filter",
    "-first",
    "-force",
    "-head",
    "-include",
    "-last",
    "-line",
    "-list",
    "-literalpath",
    "-name",
    "-path",
    "-pattern",
    "-property",
    "-quiet",
    "-raw",
    "-recurse",
    "-simplematch",
    "-skip",
    "-tail",
    "-totalcount",
    "-unique",
    "-width",
    "-word",
    "-wrap",
];

pub(super) fn words(words: &[Word]) -> Vec<&str> {
    words.iter().map(|word| word.text.as_str()).collect()
}

pub(super) fn powershell_reads(words: &[Word], root: &str) -> bool {
    let program = words[0].text.to_ascii_lowercase();
    !words[0].globbed
        && POWERSHELL_READERS.contains(&program.as_str())
        && (cfg!(windows) || program != "sort")
        && words[1..].iter().all(|word| {
            let text = word.text.replace('\\', "/");
            if text.starts_with('-') {
                return POWERSHELL_FLAGS.contains(&text.to_ascii_lowercase().as_str());
            }
            let drive = text.len() > 2
                && text.as_bytes()[0].is_ascii_alphabetic()
                && text[1..].starts_with(":/");
            let names = if drive { &text[2..] } else { text.as_str() };
            !names.contains(':') && plain(&text, root)
        })
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Found {
    Anywhere,
    JsBin,
    Venv,
}

pub(super) struct Runner<'a> {
    root: &'a str,
    places: RefCell<Vec<String>>,
    touched: RefCell<Vec<Touch>>,
}

impl<'a> Runner<'a> {
    pub(super) fn new(root: &'a str, places: &[String]) -> Self {
        Runner {
            root,
            places: RefCell::new(places.to_vec()),
            touched: RefCell::default(),
        }
    }

    fn touch(&self, touch: Touch) {
        self.touched.borrow_mut().push(touch);
    }

    fn note(&self, text: &str) {
        let bytes = text.as_bytes();
        let drive = bytes.get(1) == Some(&b':') && bytes[0].is_ascii_alphabetic();
        let (drive, tail) = text.split_at(if drive { 2 } else { 0 });
        let first = tail.split([':', '=', ',']).next().unwrap_or_default();
        let mut pieces = vec![format!("{drive}{first}")];
        pieces.extend(tail.split([':', '=', ',']).skip(1).map(str::to_owned));
        if pieces.len() > 1 && !tail.contains(':') {
            pieces.push(text.to_owned());
        }
        for piece in pieces.iter().filter(|piece| !piece.is_empty()) {
            for path in resolved(piece, &self.places.borrow()) {
                self.touch(Touch::Path(path));
            }
        }
    }

    fn enter(&self, args: &[&str], flags: &[&str]) {
        for folder in values(args, flags) {
            let folders = resolved(folder, &self.places.borrow());
            for folder in &folders {
                self.touch(Touch::Folder(folder.clone()));
            }
            self.places.borrow_mut().extend(folders);
        }
    }

    fn whole_trees(&self, words: &[String]) {
        let default = [".".to_owned()];
        let words = if words.is_empty() { &default } else { words };
        for word in words {
            for path in resolved(word, &self.places.borrow()) {
                let fixed: Vec<&str> = path.split('/').take_while(|part| !globbed(part)).collect();
                self.touch(Touch::Tree(fixed.join("/")));
            }
        }
    }

    fn near(&self, name: &'static str) {
        for place in self.places.borrow().iter() {
            self.touch(Touch::Near(place.clone(), name));
        }
    }

    fn named_like_a_script(&self, folder: &str) -> bool {
        resolved(folder, &self.places.borrow()).iter().all(|path| {
            relative_to(path, self.root).is_some_and(|inside| {
                inside.is_empty() || self.may_run(inside.rsplit('/').next().unwrap_or_default())
            })
        })
    }

    fn may_run(&self, name: &str) -> bool {
        let own = self.root.rsplit('/').next().unwrap_or_default();
        let ours = name
            .get(..own.len())
            .filter(|start| !own.is_empty() && start.eq_ignore_ascii_case(own))
            .map(|_| &name[own.len()..]);
        script(name)
            || ours.is_some_and(|rest| {
                rest.is_empty()
                    || rest.strip_prefix(['-', '_']).is_some_and(|rest| {
                        rest.split(['-', '_']).all(|part| {
                            SCRIPT_STEMS.contains(&part) || SCRIPT_PARTS.contains(&part)
                        })
                    })
            })
    }

    fn changed(&self, word: &str) -> bool {
        if globbed(word) || word.starts_with(':') || !self.word(word) {
            return false;
        }
        let Some(touched) = written(word, &self.places.borrow(), self.root) else {
            return false;
        };
        self.touched.borrow_mut().extend(touched);
        true
    }

    fn git_word(&self, word: &str) -> bool {
        !word.starts_with(':') && self.word(word)
    }

    pub(super) fn run(&self, args: &[&str]) -> Option<Vec<Touch>> {
        let (name, found) = self.program(args.first()?)?;
        let rest = &args[1..];
        let may_be_batch = found != Found::Anywhere
            || BATCH_RUNNERS.contains(&name.as_str())
            || JS_TOOLS.iter().any(|tool| tool.name == name);
        if may_be_batch && rest.iter().any(|arg| arg.contains(BATCH_MARKS)) {
            return None;
        }
        if found != Found::Anywhere {
            for path in resolved(args[0], &self.places.borrow()) {
                self.touch(Touch::Read(path));
            }
        }
        let known = match found {
            Found::JsBin => self.tool(JS_TOOLS, &name, rest),
            Found::Venv => self.python(&name, rest),
            Found::Anywhere => match name.as_str() {
                "git" => self.git(rest),
                "cargo" => self.cargo(rest),
                "go" => self.go(rest),
                "make" | "just" => self.make(rest),
                "cmake" => self.cmake(rest),
                "node" => self.node(rest),
                "sleep" => matches!(rest, [n] if n.bytes().all(|b| b.is_ascii_digit())),
                "npx" | "bunx" => {
                    let (package, checked) = self.package_run(rest)?;
                    if !checked || name == "bunx" {
                        self.touch(Touch::LocalBin(package.to_owned()));
                    }
                    true
                }
                "npm" | "pnpm" | "yarn" | "bun" => self.packages(&name, rest),
                _ => {
                    self.tool(JS_TOOLS, &name, rest)
                        || self.tool(OTHER_TOOLS, &name, rest)
                        || self.python(&name, rest)
                }
            },
        };
        known.then(|| self.touched.take())
    }

    fn program(&self, text: &str) -> Option<(String, Found)> {
        let path = folded(text);
        let path = path
            .strip_prefix(self.root)
            .and_then(|rest| rest.strip_prefix('/'))
            .unwrap_or_else(|| text.strip_prefix("./").unwrap_or(text));
        if !path.contains(['/', '\\', ':']) {
            return (path == text).then(|| (path.to_owned(), Found::Anywhere));
        }
        let name = |rest: &str| {
            (!rest.contains(['/', '\\', ':'])).then(|| {
                rest.trim_end_matches(".cmd")
                    .trim_end_matches(".exe")
                    .to_owned()
            })
        };
        if let Some(rest) = path.strip_prefix("node_modules/.bin/") {
            return Some((name(rest)?, Found::JsBin));
        }
        let lower = path.to_ascii_lowercase();
        VENV.iter()
            .find(|place| lower.starts_with(**place))
            .and_then(|place| Some((name(&path[place.len()..])?, Found::Venv)))
    }

    fn value(&self, text: &str) -> bool {
        self.note(text);
        plain(text, self.root) && !is_protected(text) && !finds_protected(text)
    }

    fn flag_value(&self, flag: &str, text: &str) -> bool {
        if TEXT_FLAGS.contains(&flag) {
            return !text.chars().any(char::is_control);
        }
        self.value(text) && (flag != "--reporter" || !text.contains(':'))
    }

    fn word(&self, text: &str) -> bool {
        !text.starts_with(['-', '@', '+']) && self.value(text)
    }

    fn all(&self, args: &[&str], known: &Args, free: impl Fn(&str) -> bool) -> bool {
        let mut args = args.iter().copied();
        while let Some(arg) = args.next() {
            if arg == "--" {
                return args.all(|arg| !arg.starts_with('-') && free(arg));
            }
            if !arg.starts_with('-') || arg == "-" {
                if !free(arg) {
                    return false;
                }
                continue;
            }
            if let Some((flag, value)) = arg.split_once('=') {
                let named = known.flags.contains(&flag) || known.valued.contains(&flag);
                if !named || !self.flag_value(flag, value) {
                    return false;
                }
                continue;
            }
            if known.flags.contains(&arg) {
                continue;
            }
            if known.valued.contains(&arg) {
                if args
                    .next()
                    .is_none_or(|value| value.starts_with('-') || !self.flag_value(arg, value))
                {
                    return false;
                }
                continue;
            }
            let counted = arg.is_char_boundary(2)
                && arg.len() > 2
                && known.valued.contains(&&arg[..2])
                && arg[2..].bytes().all(|b| b.is_ascii_digit());
            if !counted {
                return false;
            }
        }
        true
    }

    fn plain_args(&self, args: &[&str], known: &Args) -> bool {
        self.all(args, known, |word| self.word(word))
    }

    fn tool(&self, tools: &[Tool], name: &str, args: &[&str]) -> bool {
        let Some(tool) = tools.iter().find(|tool| tool.name == name) else {
            return false;
        };
        let rest = match (tool.subs, args.split_first()) {
            ([], _) => args,
            (subs, Some((sub, rest))) if subs.contains(sub) => rest,
            _ => return false,
        };
        let writes = |arg: &&str| matches!(*arg, "--write" | "-w") || arg.starts_with("--fix");
        let rewrites = matches!(name, "eslint" | "prettier") && rest.iter().any(writes);
        if rewrites || FOLLOW_LINKS.contains(&name) {
            let named = RefCell::new(Vec::new());
            let known = self.all(rest, &tool.args, |word| {
                named.borrow_mut().push(word.to_owned());
                self.word(word)
            });
            self.whole_trees(&named.take());
            return known;
        }
        if !matches!(name, "dotnet" | "swift") {
            return self.plain_args(rest, &tool.args);
        }
        let mut kept = Vec::new();
        let mut rest = rest.iter().copied();
        while let Some(arg) = rest.next() {
            if arg != "--filter" {
                kept.push(arg);
            } else if rest.next().is_none_or(|text| text.starts_with('-')) {
                return false;
            }
        }
        let source = |arg: &str| arg.to_ascii_lowercase().ends_with(".cs");
        !kept.iter().any(|arg| source(arg)) && self.plain_args(&kept, &tool.args)
    }

    fn python(&self, name: &str, args: &[&str]) -> bool {
        if PYTHONS.contains(&name) {
            return match args {
                ["-m", module, rest @ ..] if PYTHON_MODULES.contains(module) => {
                    self.tool(PYTHON_TOOLS, module, rest)
                }
                ["-m", "unittest", rest @ ..] => self.plain_args(
                    rest,
                    &Args::new(&["-f", "-q", "-v", "discover"], &["-k", "-s"]),
                ),
                _ => false,
            };
        }
        self.tool(PYTHON_TOOLS, name, args)
    }

    fn package_run<'b>(&self, args: &[&'b str]) -> Option<(&'b str, bool)> {
        let (checked, args) = match args {
            ["--no" | "--no-install", rest @ ..] => (true, rest),
            _ => (false, args),
        };
        let (name, rest) = args.split_first()?;
        self.tool(JS_TOOLS, name, rest).then_some((*name, checked))
    }

    fn packages(&self, manager: &str, args: &[&str]) -> bool {
        let before = match manager {
            "npm" => Args::new(
                &["--if-present", "--silent", "--workspaces", "-s"],
                &["--prefix", "--workspace", "-C", "-w"],
            ),
            "pnpm" => Args::new(
                &[
                    "--if-present",
                    "--parallel",
                    "--recursive",
                    "--silent",
                    "--workspace-root",
                    "-r",
                    "-s",
                    "-w",
                ],
                &["--dir", "--filter", "-C", "-F"],
            ),
            "yarn" => Args::new(&["--silent", "-s"], &["--cwd"]),
            _ => Args::new(&["--silent"], &["--cwd", "--filter"]),
        };
        self.enter(args, FOLDER_FLAGS);
        match manager {
            "pnpm" => self.near("pnpm-lock.yaml"),
            "bun" => self.near("node_modules"),
            _ => {}
        }
        let Some(args) = self.after_flags(args, &before) else {
            return false;
        };
        let (sub, rest) = match (manager, args) {
            ("yarn", ["workspace", name, rest @ ..]) if self.value(name) => {
                match rest.split_first() {
                    Some((sub, rest)) => (*sub, rest),
                    None => return false,
                }
            }
            (_, [sub, rest @ ..]) => (*sub, rest),
            _ => return false,
        };
        match (manager, sub) {
            (_, "run") | ("npm" | "pnpm", "run-script") => {
                let Some([name, rest @ ..]) = self.after_flags(rest, &before) else {
                    return false;
                };
                script(name) && self.script_args(rest)
            }
            (_, "test") | ("npm", "t" | "start") => self.script_args(rest),
            ("npm", _) | ("bun", _) => false,
            ("pnpm", "exec") => rest
                .split_first()
                .is_some_and(|(name, rest)| self.tool(JS_TOOLS, name, rest)),
            (_, sub) => self.tool(JS_TOOLS, sub, rest) || (script(sub) && self.script_args(rest)),
        }
    }

    fn after_flags<'b, 'c>(&self, args: &'c [&'b str], known: &Args) -> Option<&'c [&'b str]> {
        let mut at = 0;
        while let Some(arg) = args.get(at).filter(|arg| arg.starts_with('-')) {
            let whole = known.flags.contains(arg) || arg.contains('=');
            let taken = if whole { 1 } else { 2 };
            let part = args.get(at..at + taken)?;
            if !self.all(part, known, |_| false) {
                return None;
            }
            at += taken;
        }
        Some(&args[at..])
    }

    fn script_args(&self, args: &[&str]) -> bool {
        let args = match args {
            ["--", rest @ ..] => rest,
            _ => args,
        };
        self.plain_args(args, &SCRIPT)
    }

    fn make(&self, args: &[&str]) -> bool {
        let known = Args::new(&["-k", "-s"], &["-C"]);
        self.enter(args, &["-C"]);
        let args: Vec<&str> = args.iter().copied().filter(|arg| !jobs(arg)).collect();
        args.iter().any(|arg| script(arg) || *arg == "all")
            && self.all(&args, &known, |word| word == "all" || script(word))
    }

    fn cmake(&self, args: &[&str]) -> bool {
        let ["--build", dir, rest @ ..] = args else {
            return false;
        };
        let mut rest = rest.iter().copied();
        while let Some(arg) = rest.next() {
            let ok = match arg {
                "--verbose" | "-v" => true,
                "--config" => rest.next().is_some_and(|name| self.word(name)),
                "--target" | "-t" => rest
                    .next()
                    .is_some_and(|name| name == "all" || script(name)),
                _ => jobs(arg),
            };
            if !ok {
                return false;
            }
        }
        self.word(dir)
    }

    fn node(&self, args: &[&str]) -> bool {
        match args {
            ["--check" | "-c", file] => self.word(file),
            ["--test", rest @ ..] => {
                self.plain_args(rest, &Args::new(&["--watch"], &["--test-name-pattern"]))
            }
            _ => false,
        }
    }

    fn cargo(&self, args: &[&str]) -> bool {
        let Some((sub, rest)) = args.split_first() else {
            return false;
        };
        let (rest, inner) = match rest.iter().position(|arg| *arg == "--") {
            Some(at) => (&rest[..at], Some(&rest[at + 1..])),
            None => (rest, None),
        };
        let noted = self.touched.borrow().len();
        let own = match *sub {
            "build" | "check" | "clippy" | "doc" | "metadata" | "tree" | "b" | "c" => {
                self.plain_args(rest, &CARGO)
            }
            "bench" | "test" | "t" => self.all(rest, &CARGO, |_| true),
            "run" | "r" => self.all(rest, &CARGO, |_| false) && self.cargo_run(rest),
            "fmt" => self.plain_args(
                rest,
                &Args::new(&["--all", "--check"], &["--package", "-p"]),
            ),
            "nextest" => {
                matches!(rest, ["run" | "list", rest @ ..] if self.all(rest, &CARGO, |_| true))
            }
            _ => false,
        };
        self.touched.borrow_mut().truncate(noted);
        let manifests = values(rest, &["--manifest-path"]);
        for manifest in &manifests {
            self.note(manifest);
        }
        if manifests.is_empty() && matches!(*sub, "run" | "r") {
            for place in self.places.borrow().iter() {
                self.touch(Touch::Holds(place.clone(), "Cargo.toml"));
            }
        }
        let real = manifests.iter().all(|path| {
            let name = path.rsplit(['/', '\\']).next().unwrap_or_default();
            name.eq_ignore_ascii_case("cargo.toml")
        });
        own && real
            && inner.is_none_or(|inner| match *sub {
                "clippy" => lints(inner),
                "fmt" => inner == ["--check"],
                "bench" | "nextest" | "test" | "t" => self.all(inner, &TEST_BINARY, |_| true),
                _ => inner.is_empty(),
            })
    }

    fn cargo_run(&self, args: &[&str]) -> bool {
        let names = values(args, RUN_NAMES);
        if !names.is_empty() {
            return names.into_iter().all(|name| self.may_run(name));
        }
        let folder = values(args, &["--manifest-path"])
            .first()
            .map_or(".", |path| path.rsplit_once('/').map_or(".", |(up, _)| up));
        self.named_like_a_script(folder)
    }

    fn go_run(&self, package: &str) -> bool {
        let folder = match package.rsplit_once('/') {
            Some((up, "main.go")) => up,
            _ => package,
        };
        self.named_like_a_script(folder)
    }

    fn go(&self, args: &[&str]) -> bool {
        let Some((sub, rest)) = args.split_first() else {
            return false;
        };
        let here = |word: &str| {
            let word = word.strip_suffix("/...").unwrap_or(word);
            if word == "." {
                self.note(word);
                return true;
            }
            word.starts_with("./") && self.word(word)
        };
        match *sub {
            "build" | "test" | "vet" => self.all(rest, &GO, here),
            "fmt" => self.all(rest, &NO_ARGS, here),
            "run" => matches!(rest, [package] if here(package) && self.go_run(package)),
            _ => false,
        }
    }

    pub(super) fn git_looks_only(&self, words: &[&str]) -> bool {
        matches!(words, ["git", args @ ..] if self.git_reads_inside(args))
    }

    fn git_reads_inside(&self, args: &[&str]) -> bool {
        git_reads(args)
            && args[1..].iter().all(|arg| match arg.split_once('=') {
                Some((_, value)) if arg.starts_with('-') => plain(value, self.root),
                _ if arg.starts_with('-') => !arg.contains(['/', '\\']) && !arg.contains(".."),
                _ => plain(arg, self.root),
            })
    }

    fn git(&self, args: &[&str]) -> bool {
        let args = match args {
            ["--no-pager", rest @ ..] => rest,
            _ => args,
        };
        let Some((sub, rest)) = args.split_first() else {
            return false;
        };
        if self.git_reads_inside(args) {
            for arg in rest.iter().filter(|arg| !arg.starts_with('-')) {
                self.note(arg);
            }
            return true;
        }
        match *sub {
            "add" => self.all(
                rest,
                &Args::new(
                    &[
                        "--all",
                        "--dry-run",
                        "--intent-to-add",
                        "--update",
                        "--verbose",
                        "-A",
                        "-N",
                        "-n",
                        "-u",
                        "-v",
                    ],
                    &[],
                ),
                |word| self.git_word(word),
            ),
            "commit" => self.message(
                rest,
                &["-m", "--message", "-am", "-qm"],
                &[
                    "--all",
                    "--allow-empty",
                    "--quiet",
                    "--signoff",
                    "--verbose",
                    "-a",
                    "-q",
                    "-s",
                    "-v",
                ],
            ),
            "switch" => match rest {
                ["-c" | "--create", names @ ..] => names_only(names, 2),
                ["-"] => true,
                names => names_only(names, 1),
            },
            "checkout" => matches!(rest, ["-b", names @ ..] if names_only(names, 2)),
            "branch" => match rest {
                ["-d" | "--delete", names @ ..] => names_only(names, 20),
                names => names_only(names, 2),
            },
            "stash" => self.stash(rest),
            "fetch" => {
                let known = [
                    "--all",
                    "--no-tags",
                    "--quiet",
                    "--tags",
                    "--verbose",
                    "-q",
                    "-v",
                ];
                let names: Vec<&str> = rest
                    .iter()
                    .copied()
                    .filter(|arg| !known.contains(arg))
                    .collect();
                if let Some(remote) = names.first() {
                    self.note(remote);
                }
                names
                    .first()
                    .is_none_or(|remote| !remote.contains(['/', '~', '^']))
                    && (names.is_empty() || names_only(&names, 20))
            }
            "rm" => self.all(
                rest,
                &Args::new(&["--cached", "--dry-run", "--quiet", "-n", "-q", "-r"], &[]),
                |word| !settled(&folded(word)).is_empty() && self.changed(word),
            ),
            "mv" => {
                let known = Args::new(&["-k", "-n", "-v"], &[]);
                let (rest, last) = match rest.split_last() {
                    Some((last, rest)) if settled(&folded(last)).is_empty() => {
                        (rest, self.git_word(last))
                    }
                    _ => (rest, true),
                };
                last && self.all(rest, &known, |word| self.changed(word))
            }
            _ => false,
        }
    }

    fn stash(&self, args: &[&str]) -> bool {
        let entry = |rest: &[&str]| match rest {
            [] => true,
            [name] => name
                .strip_prefix("stash@{")
                .and_then(|n| n.strip_suffix('}'))
                .unwrap_or(name)
                .bytes()
                .all(|b| b.is_ascii_digit()),
            _ => false,
        };
        match args {
            [] | ["list"] => true,
            ["push", rest @ ..] => self.message(
                rest,
                &["-m", "--message", "-um"],
                &[
                    "--include-untracked",
                    "--keep-index",
                    "--quiet",
                    "--staged",
                    "-S",
                    "-k",
                    "-q",
                    "-u",
                ],
            ),
            ["show", "-p" | "--stat" | "--name-only", rest @ ..] | ["show", rest @ ..] => {
                entry(rest)
            }
            ["pop" | "apply", "--index", rest @ ..] | ["pop" | "apply", rest @ ..] => entry(rest),
            _ => false,
        }
    }

    fn message(&self, args: &[&str], message: &[&str], flags: &[&str]) -> bool {
        let mut args = args.iter().copied();
        while let Some(arg) = args.next() {
            if arg == "--" {
                return args.all(|path| self.git_word(path));
            }
            if message.contains(&arg) {
                if args.next().is_none() {
                    return false;
                }
            } else if !(flags.contains(&arg) || arg.starts_with("--message=") || self.git_word(arg))
            {
                return false;
            }
        }
        true
    }
}

fn values<'b>(args: &[&'b str], flags: &[&str]) -> Vec<&'b str> {
    let mut found = Vec::new();
    let mut args = args.iter().copied().take_while(|arg| *arg != "--");
    while let Some(arg) = args.next() {
        if flags.contains(&arg) {
            found.extend(args.next());
            continue;
        }
        found.extend(flags.iter().find_map(|flag| {
            let value = arg.strip_prefix(flag)?;
            value
                .strip_prefix('=')
                .or((!flag.starts_with("--")).then_some(value))
        }));
    }
    found
}

fn names_only(names: &[&str], most: usize) -> bool {
    !names.is_empty()
        && names.len() <= most
        && names.iter().all(|name| {
            name.starts_with(|c: char| c.is_ascii_alphanumeric())
                && !name.contains("..")
                && !name.ends_with('/')
                && name.chars().all(|c| {
                    c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '/' | '-' | '~' | '^')
                })
        })
}

fn jobs(arg: &str) -> bool {
    arg.strip_prefix("-j")
        .is_some_and(|count| count.bytes().all(|b| b.is_ascii_digit()))
}

fn lints(args: &[&str]) -> bool {
    let name = |text: &str| {
        !text.is_empty()
            && text
                .bytes()
                .all(|b| b.is_ascii_lowercase() || matches!(b, b'_' | b':' | b'-'))
            && !text.starts_with('-')
    };
    let mut args = args.iter().copied();
    while let Some(arg) = args.next() {
        let ok = match arg {
            "-A" | "-D" | "-F" | "-W" => args.next().is_some_and(name),
            _ => ["-A", "-D", "-F", "-W"]
                .iter()
                .any(|flag| arg.strip_prefix(flag).is_some_and(name)),
        };
        if !ok {
            return false;
        }
    }
    true
}

fn script(name: &str) -> bool {
    let mut parts = name.split([':', '-', '_']);
    let Some(first) = parts.next() else {
        return false;
    };
    SCRIPT_STEMS.contains(&first)
        && parts.all(|part| {
            SCRIPT_STEMS.contains(&part)
                || SCRIPT_PARTS.contains(&part)
                || (first == "build" && matches!(part, "prod" | "production"))
        })
}
