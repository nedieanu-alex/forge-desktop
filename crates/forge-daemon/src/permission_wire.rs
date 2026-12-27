use std::collections::HashSet;
use std::path::{Path, PathBuf};

use forge_core::hydra::McpCap;
use forge_core::ipc::Request;
use forge_core::question;
use forge_core::surface::Class;
use forge_core::surface::approval::{ApprovalView, Asker};
use forge_core::surface::careful::opens_a_page;
use forge_core::surface::engine_permission::{
    self as permission, PERMISSION_TOOL_ENGINE, PermissionAsk, PermissionVerdict,
};
use forge_core::surface::ordinary::{
    Shell, Touch, decides_downloads, fits, globbed, is_protected, looks, ordinary_in,
};
use forge_core::surface::read_only::is_read_only;
use forge_core::{ProjectId, SessionId, now_ms};
use forge_engines::acp::policy::confine;
use forge_paths::fence::ProcessFence;
use forge_paths::project::ProjectDirs;
use forge_store::StoreError;

use crate::alone_wire::Gate;
use crate::approvals::{Answer, Ask, AskFor, LiveAnswer};
use crate::his_rules::Step;
use crate::hub::blocking;
use crate::question_wire::QuestionCtx;
use crate::server::Shared;

const WAIT_FACTOR: u32 = 262;
const GLOB_ENTRIES: usize = 20_000;
const PATH_PARTS: usize = 100;
const ENGINE_LABEL: &str = "Claude Code";
const SKIPPED: &str =
    "(skipped: the person did not choose; decide yourself and say what you chose)";

pub(crate) async fn handle(shared: &Shared, cap: McpCap, ask: PermissionAsk) -> PermissionVerdict {
    let Some((me, scope)) = shared.caps.session(&cap) else {
        return permission::failed(&ask, "this turn has ended");
    };
    if !scope.allows_build() {
        return permission::failed(&ask, "this turn is read-only");
    }
    if ask.tool_name == PERMISSION_TOOL_ENGINE {
        return permission::self_call();
    }
    let Place {
        project,
        asker,
        roots,
        folder,
    } = match place(shared, me).await {
        Ok(found) => found,
        Err(err) => return permission::failed(&ask, &err.to_string()),
    };
    if ask.tool_name == permission::QUESTION_TOOL {
        return ask_person(shared, &cap, me, project, &asker, &ask).await;
    }
    if shared.pages.turned_away(me, &ask) {
        return PermissionVerdict::deny(PAGES_OPEN_IN_FORGE);
    }
    let (free, everyday) = judged(&ask, &roots, folder.as_deref());
    if free {
        return PermissionVerdict::allow(&ask);
    }
    let key = permission::rule_key(&ask);
    let exact = permission::exact_key(&ask);
    let base = folder.clone().unwrap_or_default();
    let forge_files = names_closed_files(shared, &ask.input.to_string(), me).await
        || crate::his_rules::climbs_out(&permission::command_line(&ask), &base, shared.data.root());
    let step = crate::rules_wire::Step {
        key: &key,
        exact: exact.as_deref(),
        forge_files,
    };
    match crate::rules_wire::covering_step(shared, step, project, project, me).await {
        Ok(Some(rule)) => {
            crate::rules_wire::announce_use(shared, &rule, me).await;
            return PermissionVerdict::allow(&ask);
        }
        Ok(None) => {}
        Err(err) => return permission::failed(&ask, &err.to_string()),
    }
    let his = match crate::his_rules::step(shared, me, &ask, &base).await {
        Ok(his) => his,
        Err(err) => return permission::failed(&ask, &err.to_string()),
    };
    if his != Step::NotHis && forge_files {
        return PermissionVerdict::deny(FORGE_FILES_CLOSED);
    }
    if his == Step::Runs {
        return PermissionVerdict::allow(&ask);
    }
    if everyday {
        match crate::rules_wire::covering_auto(shared, project, me).await {
            Ok(Some(rule)) => {
                crate::rules_wire::announce_use(shared, &rule, me).await;
                return PermissionVerdict::allow(&ask);
            }
            Ok(None) => {}
            Err(err) => return permission::failed(&ask, &err.to_string()),
        }
    }
    if forge_files {
        match crate::rules_wire::full_for(shared, &key, project, project, me).await {
            Ok(true) => return PermissionVerdict::deny(FORGE_FILES_CLOSED),
            Ok(false) => {}
            Err(err) => return permission::failed(&ask, &err.to_string()),
        }
    }
    let mut intent = permission::intent(&ask, ENGINE_LABEL);
    let what = intent.what.clone();
    let gate = crate::alone_wire::gate(shared, me, &what).await;
    if let Gate::Aside(why) = gate {
        return PermissionVerdict::deny(why);
    }
    if !shared.approvals.watched() {
        return permission::no_window(&ask);
    }
    crate::approvals::sweep(&shared.hub, &shared.approvals, &shared.caps).await;
    if let Step::Asks(why) = his {
        intent.targets.push(format!("Asks because {why}"));
    }
    let opened = shared.approvals.open_capped(|id| Ask {
        view: ApprovalView::for_entry(id, project, asker, &key, Class::External, intent, now_ms())
            .exactly(exact)
            .guarding(forge_files),
        cap: cap.clone(),
        entry: AskFor::Engine {
            key: key.clone(),
            ordinary: everyday,
            forge_files,
        },
        input: ask.input.clone(),
        typed: Request::Ping,
        only_project: Some(project),
        print: None,
    });
    let (view, mut answer) = match opened {
        Ok(opened) => opened,
        Err(why) => return permission::failed(&ask, &why),
    };
    crate::approvals::requested(&shared.hub, &view).await;
    if let Gate::Watched = gate {
        crate::alone_wire::watch_card(shared, me, view.id, what);
    }
    let wait = shared.approval_wait.saturating_mul(WAIT_FACTOR);
    let _silence_is_fine = shared.turns.person_wait(me).await;
    let answer = match tokio::time::timeout(wait, &mut answer).await {
        Ok(answer) => answer.ok(),
        Err(_) => {
            crate::approvals::expire_now(&shared.hub, &shared.approvals, view.id).await;
            None
        }
    };
    verdict(&ask, answer)
}

pub(crate) const PAGES_OPEN_IN_FORGE: &str = "Web pages open in Forge's own browser, not in the person's. Call browser_navigate with the address, then forge_do(\"browser.show\", {}) so the person sees it. Run this same command once more only if the person named their own browser, or if it does not open a page at all.";

/// The last command per session that was sent to Forge's browser instead.
#[derive(Default)]
pub(crate) struct PagesTurnedAway(std::sync::Mutex<std::collections::HashMap<SessionId, String>>);

impl PagesTurnedAway {
    fn turned_away(&self, me: SessionId, ask: &PermissionAsk) -> bool {
        let command = ask.input.get("command").and_then(serde_json::Value::as_str);
        let Some(line) = command.filter(|line| opens_a_page(line)) else {
            return false;
        };
        let mut last = self.0.lock().unwrap_or_else(|held| held.into_inner());
        if last.get(&me).is_some_and(|before| before == line) {
            last.remove(&me);
            return false;
        }
        last.insert(me, line.to_owned());
        true
    }
}

pub(crate) const CHOOSE_YOURSELF: &str = "Nobody can answer now. Choose the safest sensible option yourself, go on, and say in the report what you chose.";
pub(crate) const FORGE_FILES_CLOSED: &str = "This names Forge's own files (its database, Vault or sign-in), which stay closed under Full control. Do the work another way, or leave this step out and say so at the end; do not try to reach them differently.";
const FORGE_FILES: &[&str] = &["forge.db", "vault", "ipc"];
const HIS_FOLDER: &str = "assistant";

pub(crate) async fn names_closed_files(shared: &Shared, text: &str, me: SessionId) -> bool {
    let root = shared.data.root();
    if names_forge_files(text, root) {
        return true;
    }
    if !names_inside(text, root, &[HIS_FOLDER]) {
        return false;
    }
    let his = blocking(&shared.store, move |s| crate::his_rules::master_of(s, me)).await;
    !matches!(his, Ok(Some(_)))
}

pub(crate) fn names_forge_files(text: &str, root: &Path) -> bool {
    names_inside(text, root, FORGE_FILES)
}

fn names_inside(text: &str, root: &Path, files: &[&str]) -> bool {
    let plain = |text: &str| {
        let mut out = String::with_capacity(text.len());
        for c in text.to_lowercase().chars() {
            let c = if c == '\\' { '/' } else { c };
            if c != '/' || !out.ends_with('/') {
                out.push(c);
            }
        }
        out.replace("/ ", " ")
    };
    let text = plain(text);
    let root = plain(&root.to_string_lossy());
    let root = root.trim_start_matches("/?/").trim_end_matches('/');
    if root.is_empty() {
        return false;
    }
    let mut places = vec![root.to_owned()];
    if let Some((drive, rest)) = root.split_once(":/") {
        places.push(format!("/{drive}/{rest}"));
    }
    if let Some((_, name)) = root.split_once("/appdata/local/") {
        for home in [
            "appdata/local",
            "%localappdata%",
            "localappdata",
            "{localappdata}",
        ] {
            places.push(format!("{home}/{name}"));
        }
    }
    let library = "library/application support/";
    if let Some(at) = root.find(library) {
        places.push(root[at..].to_owned());
    }
    places.iter().any(|place| {
        text.match_indices(place.as_str()).any(|(at, _)| {
            let rest = &text[at + place.len()..];
            match rest.strip_prefix('/') {
                Some(inside) => {
                    let name = inside
                        .split(|c: char| !(c.is_alphanumeric() || "._-*".contains(c)))
                        .next()
                        .unwrap_or_default();
                    name.is_empty()
                        || name.contains('*')
                        || files.iter().any(|own| name.starts_with(own))
                }
                None => !rest.starts_with(|c: char| c.is_alphanumeric() || "._-".contains(c)),
            }
        })
    })
}

async fn ask_person(
    shared: &Shared,
    cap: &McpCap,
    me: SessionId,
    project: ProjectId,
    asker: &Asker,
    ask: &PermissionAsk,
) -> PermissionVerdict {
    if asker.head.is_some() {
        return PermissionVerdict::deny(
            "A head does not ask the person. Choose the safest option and say which one, or put the question in your final answer for the lead.",
        );
    }
    let Some(questions) = question::of_tool_input(&ask.input) else {
        return PermissionVerdict::deny(
            "Forge could not read this question. Write it in your reply instead and end your turn.",
        );
    };
    let words = questions.first().map_or("a question", |one| &one.text);
    if let Gate::Aside(_) = crate::alone_wire::gate(shared, me, words).await {
        return PermissionVerdict::deny(CHOOSE_YOURSELF);
    }
    if !shared.approvals.watched() {
        return PermissionVerdict::deny(
            "No Forge window is open, so nobody can answer now. Write the question in your reply and end your turn.",
        );
    }
    let _silence_is_fine = shared.turns.person_wait(me).await;
    let ctx = QuestionCtx::of(shared);
    let turn = shared.approvals.one_question_at_a_time(me);
    let _turn = turn.lock().await;
    if matches!(ctx.pending(me).await, Ok(Some(_))) {
        return PermissionVerdict::deny(
            "A question of yours is already on the person's screen. End your turn; the answer comes as the next message.",
        );
    }
    let mut answers = serde_json::Map::new();
    for asked in &questions {
        let wait = match crate::alone_wire::gate(shared, me, &asked.text).await {
            Gate::Aside(_) => return PermissionVerdict::deny(CHOOSE_YOURSELF),
            Gate::Watched => crate::alone_wire::card_wait(shared),
            Gate::Open => shared.approval_wait.saturating_mul(WAIT_FACTOR),
        };
        let answer = ctx
            .put_to_person(
                me,
                project,
                ENGINE_LABEL,
                asked,
                || shared.caps.session(cap).is_none(),
                wait,
            )
            .await;
        let said = match answer {
            Some(LiveAnswer::Answered(text)) => asked.full_answer(&text),
            Some(LiveAnswer::Skipped) => SKIPPED.to_owned(),
            None => {
                crate::alone_wire::unanswered(shared, me, &asked.text).await;
                return PermissionVerdict::deny(
                    "The person did not answer this question. If it still matters, write it in your reply and end your turn.",
                );
            }
        };
        answers.insert(asked.asked.clone(), said.into());
    }
    PermissionVerdict::answered(ask, &answers.into())
}

pub(crate) struct Place {
    pub(crate) project: ProjectId,
    asker: Asker,
    pub(crate) roots: Vec<String>,
    pub(crate) folder: Option<PathBuf>,
}

pub(crate) async fn place(shared: &Shared, me: SessionId) -> Result<Place, StoreError> {
    blocking(&shared.store, move |s| {
        let row = s.session_row(me)?;
        let head = s.head_by_session(me)?;
        let project = row.session.project;
        let root = s
            .projects()?
            .into_iter()
            .find(|known| known.id == project)
            .map(|known| known.root)
            .ok_or_else(|| StoreError::NotFound("project"))?;
        let folder = match head.as_ref().filter(|head| head.branch.is_some()) {
            Some(head) => ProjectDirs::open(&root)
                .ok()
                .map(|dirs| dirs.head_worktree(head.slug.as_str())),
            None => Some(root.clone()),
        };
        let mut roots = vec![root.to_string_lossy().into_owned()];
        if let Some(folder) = folder.as_ref().filter(|folder| **folder != root) {
            roots.push(folder.to_string_lossy().into_owned());
        }
        Ok(Place {
            project,
            asker: Asker::from_row(&row, head.as_ref()),
            roots,
            folder,
        })
    })
    .await
}

fn judged(ask: &PermissionAsk, roots: &[String], folder: Option<&Path>) -> (bool, bool) {
    let reads = is_read_only(ask, roots);
    let shell = if ask.tool_name == "PowerShell" {
        Shell::PowerShell
    } else {
        Shell::Bash
    };
    let line = ask.input.get("command").and_then(serde_json::Value::as_str);
    let stays = !reads
        || folder
            .or_else(|| roots.first().map(Path::new))
            .zip(line)
            .is_some_and(|(base, line)| looks_stay(roots, base, line, shell));
    let everyday = stays && folder.is_some_and(|folder| is_ordinary(ask, folder, None));
    let free = reads && stays && (everyday || ask.tool_name != "PowerShell");
    (free, everyday)
}

pub(crate) fn looks_stay(roots: &[String], base: &Path, line: &str, shell: Shell) -> bool {
    let Some(found) = looks(line, shell, &base.to_string_lossy()) else {
        return false;
    };
    let given = roots;
    let roots: Vec<PathBuf> = roots
        .iter()
        .filter_map(|root| Path::new(root).canonicalize().ok())
        .collect();
    let holding = |path: &Path| {
        let real = path.canonicalize().ok()?;
        roots
            .iter()
            .filter(|root| real.starts_with(root))
            .max_by_key(|root| root.as_os_str().len())
    };
    let Some(folder) = holding(base) else {
        return false;
    };
    let opened = |given: &&Path| given.canonicalize().is_ok_and(|real| real == *folder);
    if (found.git || mentions_git(line))
        && !given
            .iter()
            .map(Path::new)
            .find(opened)
            .is_some_and(|root| git_stays(root, base))
    {
        return false;
    }
    if (found.git && nested_repository(&roots, base))
        || found
            .folders
            .iter()
            .any(|place| nested_repository(&roots, Path::new(place)))
    {
        return false;
    }
    let tree = |path: &Path| tree_stays(folder, path, true, &mut { GLOB_ENTRIES });
    let mut named = false;
    for (path, expands) in &found.paths {
        if path.split('/').count() > PATH_PARTS {
            return false;
        }
        let place = Path::new(path);
        if *expands {
            let fixed: Vec<&str> = path.split('/').take_while(|part| !globbed(part)).collect();
            let start = PathBuf::from(format!("{}/", fixed.join("/")));
            if (start.exists() && holding(&start).is_none()) || !reaches_inside(folder, path) {
                return false;
            }
        } else if place.exists() {
            named = true;
            if holding(place).is_none() || (found.follows && place.is_dir() && !tree(place)) {
                return false;
            }
        }
    }
    named || !found.follows || tree(base)
}

fn mentions_git(line: &str) -> bool {
    line.split(|c: char| c.is_whitespace() || ";|&()<>`$\"'{}=,".contains(c))
        .filter_map(|word| word.rsplit(['/', '\\']).next())
        .any(|name| name.eq_ignore_ascii_case("git") || name.eq_ignore_ascii_case("git.exe"))
}

fn git_stays(folder: &Path, base: &Path) -> bool {
    let under = |path: Option<&Path>, name: &str| {
        path.is_some_and(|path| path.file_name().is_some_and(|own| own == name))
    };
    let worktrees = folder.parent();
    let head = under(worktrees, "worktrees") && under(worktrees.and_then(Path::parent), ".forge");
    let project = folder
        .ancestors()
        .nth(if head { 3 } else { 0 })
        .unwrap_or(folder);
    let Ok(dirs) = ProjectDirs::open(project) else {
        return false;
    };
    let config = Path::new("xdg-config").join("git").join("config");
    let mut others = vec![dirs.tools().join(&config)];
    if head && let Some(slug) = folder.file_name().and_then(|slug| slug.to_str()) {
        others.push(dirs.head_scratch(slug).join("tools").join(&config));
    }
    let fence = || ProcessFence::for_project(&dirs).map_err(std::io::Error::other);
    let safe =
        |dir: &Path| forge_git::agent_risk(dir, &others, &fence).is_ok_and(|keys| keys.is_empty());
    safe(base) && (base == folder || safe(folder))
}

fn command_git_stays(ask: &PermissionAsk, folder: &Path, base: &Path) -> bool {
    let shell = if ask.tool_name == "PowerShell" {
        Shell::PowerShell
    } else {
        Shell::Bash
    };
    let Some(line) = ask.input.get("command").and_then(serde_json::Value::as_str) else {
        return true;
    };
    let uses_git = mentions_git(line)
        || looks(line, shell, &base.to_string_lossy()).is_some_and(|found| found.git);
    !uses_git || git_stays(folder, base)
}

fn nested_repository(roots: &[PathBuf], path: &Path) -> bool {
    path.canonicalize().is_ok_and(|real| {
        real.ancestors()
            .take_while(|up| !roots.iter().any(|root| root == up))
            .any(|up| up.join(".git").exists() || up.join("HEAD").is_file())
    })
}

pub(crate) fn is_ordinary(ask: &PermissionAsk, folder: &Path, cwd: Option<&Path>) -> bool {
    let here = cwd.map(Path::to_string_lossy);
    let base = cwd.unwrap_or(folder);
    let stays = cwd.is_none_or(|cwd| {
        on_disk(
            folder,
            folder,
            &Touch::Folder(cwd.to_string_lossy().into_owned()),
        )
    });
    stays
        && ordinary_in(ask, &folder.to_string_lossy(), here.as_deref())
            .is_some_and(|touched| touched.iter().all(|touch| on_disk(folder, base, touch)))
        && command_git_stays(ask, folder, base)
}

fn on_disk(folder: &Path, base: &Path, touch: &Touch) -> bool {
    let (Touch::Read(named)
    | Touch::Write(named)
    | Touch::Path(named)
    | Touch::Folder(named)
    | Touch::Tree(named)
    | Touch::Near(named, _)
    | Touch::Holds(named, _)
    | Touch::LocalBin(named)) = touch;
    if named.split('/').count() > PATH_PARTS {
        return false;
    }
    let place = |path: &str| confine(folder, &base.join(path), true).ok();
    match touch {
        Touch::Read(path) => place(path).is_some(),
        Touch::Write(path) => place(path)
            .and_then(|real| inside(folder, &real))
            .is_some_and(|rest| {
                let package = Path::new(&rest)
                    .file_name()
                    .is_some_and(|name| name.eq_ignore_ascii_case("package.json"));
                !is_protected(&rest)
                    && !decides_downloads(&rest)
                    && !(package && near(folder, &folder.join(&rest), "pnpm-lock.yaml"))
            }),
        Touch::Path(path) => stays(folder, &base.join(path)) && reaches_inside(folder, path),
        Touch::Folder(path) => {
            let path = base.join(path);
            path.is_dir() && stays(folder, &path)
        }
        Touch::Tree(path) => tree_stays(folder, &base.join(path), false, &mut { GLOB_ENTRIES }),
        Touch::Near(place, name) => near(folder, Path::new(place), name),
        Touch::Holds(place, name) => base.join(place).join(name).is_file(),
        Touch::LocalBin(name) => {
            let bin = base.join("node_modules").join(".bin");
            [name.clone(), format!("{name}.cmd")]
                .iter()
                .any(|file| bin.join(file).is_file())
        }
    }
}

fn inside(folder: &Path, real: &Path) -> Option<String> {
    let root = folder.canonicalize().ok()?;
    let rest = real.strip_prefix(root).ok()?;
    Some(rest.to_string_lossy().into_owned())
}

fn stays(folder: &Path, path: &Path) -> bool {
    confine(folder, path, true)
        .ok()
        .and_then(|real| inside(folder, &real))
        .is_some_and(|rest| !is_protected(&rest))
}

fn near(folder: &Path, place: &Path, name: &str) -> bool {
    place
        .ancestors()
        .take_while(|up| confine(folder, up, true).is_ok())
        .any(|up| up.join(name).exists())
}

fn reaches_inside(folder: &Path, path: &str) -> bool {
    if !globbed(path) {
        return true;
    }
    let parts: Vec<&str> = path.split('/').collect();
    if parts.len() > PATH_PARTS {
        return false;
    }
    let fixed = parts.iter().take_while(|part| !globbed(part)).count();
    let start = format!("{}/", parts[..fixed].join("/"));
    let mut left = GLOB_ENTRIES;
    links_stay(folder, Path::new(&start), &parts[fixed..], &mut left)
}

fn tree_stays(folder: &Path, dir: &Path, every: bool, left: &mut usize) -> bool {
    let mut open = vec![dir.to_path_buf()];
    let mut followed = HashSet::new();
    while let Some(dir) = open.pop() {
        let Ok(entries) = std::fs::read_dir(&dir) else {
            continue;
        };
        for entry in entries.flatten() {
            if *left == 0 {
                return false;
            }
            *left -= 1;
            let Ok(kind) = entry.file_type() else {
                return false;
            };
            let (name, path) = (entry.file_name(), entry.path());
            if kind.is_symlink() {
                if !stays(folder, &path) {
                    return false;
                }
                let real = path.canonicalize().ok().filter(|real| real.is_dir());
                if real.is_some_and(|real| followed.insert(real)) {
                    open.push(path);
                }
            } else if kind.is_dir() && (every || name != ".git" && name != "node_modules") {
                open.push(path);
            }
        }
    }
    true
}

fn links_stay(folder: &Path, dir: &Path, parts: &[&str], left: &mut usize) -> bool {
    let Some((part, rest)) = parts.split_first() else {
        return true;
    };
    if !globbed(part) {
        let next = dir.join(part);
        return stays(folder, &next) && links_stay(folder, &next, rest, left);
    }
    if *part == "**" {
        return tree_stays(folder, dir, false, left);
    }
    let Ok(entries) = std::fs::read_dir(dir) else {
        return true;
    };
    for entry in entries.flatten() {
        if *left == 0 {
            return false;
        }
        *left -= 1;
        let name = entry.file_name().to_string_lossy().to_lowercase();
        if !fits(&part.to_lowercase(), &name) {
            continue;
        }
        let path = entry.path();
        let link = entry.file_type().is_ok_and(|kind| kind.is_symlink());
        if link && !stays(folder, &path) {
            return false;
        }
        if !rest.is_empty() && path.is_dir() && !links_stay(folder, &path, rest, left) {
            return false;
        }
    }
    true
}

fn verdict(ask: &PermissionAsk, answer: Option<Answer>) -> PermissionVerdict {
    match answer {
        Some(Answer::Ran(Ok(_))) => PermissionVerdict::allow(ask),
        Some(Answer::Ran(Err(err))) => permission::failed(ask, &err.message),
        Some(Answer::Denied) => permission::denied_by_user(ask),
        Some(Answer::Expired) | None => permission::expired(ask),
    }
}
