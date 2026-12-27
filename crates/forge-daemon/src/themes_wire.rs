use std::collections::{BTreeMap, BTreeSet};
use std::fs::File;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use forge_core::ipc::{IpcError, IpcErrorCode, Reply};
use forge_core::ipc_m8::{CallRefusal, ThemeCall, ThemeKind, ThemeReply};
use forge_core::settings::NamedList;
use forge_core::views_m8::{
    Appearance, IconSetRow, IconSetView, Origin, Rgb, StoreRow, ThemeRow, ThemeTokens, ThemeView,
};
use forge_core::{ProjectId, SessionId};
use forge_themes::{
    Family, IconTheme, MAX_THEME_BYTES, ZedTheme, parse_family, parse_icon_theme, slug, strip,
    tokens,
};
use serde_json::Value;

use crate::hub::blocking;
use crate::server::Shared;
use crate::theme_list::{AuthorPages, Download, SourceError, ThemeSource};

const MAX_THEME_FILES: usize = 200;
const MAX_FOLDER_FILES: usize = 50;
const MAX_MANIFESTS: usize = 8;
const MAX_SETS: usize = 200;
const MAX_FOUND: usize = 50;
const MAX_SET_BYTES: u64 = 5 * 1024 * 1024;
const MAX_SVG_BYTES: u64 = 512 * 1024;
const MAX_DOWNLOAD_BYTES: usize = 10 * 1024 * 1024;
const C_DRIVE_CAP: u64 = 50 * 1024 * 1024;
const SEARCH_WAIT: Duration = Duration::from_secs(15);
const INSTALL_WAIT: Duration = Duration::from_secs(25);
const SET_MANIFEST: &str = "icon-theme.json";
const ORIGIN_KEY: &str = "forge_origin";
const THEME_FILE: &str = "the theme file";
const STORE_NAME: &str = "the theme list";

pub(crate) trait Volume: Send + Sync {
    fn kept_free(&self, path: &Path) -> bool;
}

struct SystemVolume;

#[cfg(windows)]
impl Volume for SystemVolume {
    fn kept_free(&self, path: &Path) -> bool {
        use std::path::{Component, Prefix};
        match path.components().next() {
            Some(Component::Prefix(prefix)) => match prefix.kind() {
                Prefix::Disk(letter) | Prefix::VerbatimDisk(letter) => {
                    letter.eq_ignore_ascii_case(&b'C')
                }
                Prefix::Verbatim(_)
                | Prefix::VerbatimUNC(_, _)
                | Prefix::DeviceNS(_)
                | Prefix::UNC(_, _) => false,
            },
            Some(_) | None => false,
        }
    }
}

#[cfg(not(windows))]
impl Volume for SystemVolume {
    fn kept_free(&self, _path: &Path) -> bool {
        false
    }
}

#[derive(Clone)]
struct Env {
    store: Arc<dyn ThemeSource>,
    volume: Arc<dyn Volume>,
}

impl Env {
    fn production() -> Self {
        Env {
            store: Arc::new(AuthorPages),
            volume: Arc::new(SystemVolume),
        }
    }
}

#[derive(Clone)]
struct Layout {
    themes: PathBuf,
    icons: PathBuf,
}

enum Who {
    Person { base: Option<PathBuf> },
    Agent { root: PathBuf, session: SessionId },
}

impl Who {
    fn origin(&self) -> Origin {
        match self {
            Who::Agent { session, .. } => Origin::Agent { session: *session },
            Who::Person { .. } => Origin::Person,
        }
    }
}

fn ipc(code: IpcErrorCode, message: impl Into<String>) -> IpcError {
    IpcError {
        code,
        message: message.into(),
    }
}

fn failed(what: &str, detail: impl std::fmt::Display) -> CallRefusal {
    CallRefusal::Failed {
        what: what.to_owned(),
        detail: detail.to_string(),
    }
}

fn invalid(field: &str, why: impl Into<String>) -> CallRefusal {
    CallRefusal::Invalid {
        field: field.to_owned(),
        why: why.into(),
    }
}

fn not_found(what: impl Into<String>) -> CallRefusal {
    CallRefusal::NotFound { what: what.into() }
}

fn theme_error(err: forge_themes::ThemeError) -> CallRefusal {
    match err {
        forge_themes::ThemeError::TooLarge { max, .. } => CallRefusal::TooLarge {
            what: THEME_FILE.to_owned(),
            max_bytes: max as u64,
        },
        other => invalid("path", other.to_string()),
    }
}

pub(crate) async fn handle(
    shared: &Shared,
    actor: Option<SessionId>,
    call: ThemeCall,
) -> Result<Reply, IpcError> {
    let writes = matches!(call, ThemeCall::Import { .. } | ThemeCall::Remove { .. });
    if writes
        && actor.is_none()
        && (crate::surface_wire::current_workflow().is_some()
            || crate::surface_wire::current_device().is_some())
    {
        return Ok(Reply::Themes {
            reply: ThemeReply::Refused(CallRefusal::PeopleOnly {
                why: "a workflow step or a phone never imports or removes themes; the user does it in Settings › Appearance".to_owned(),
            }),
        });
    }
    if matches!(call, ThemeCall::Install { .. }) && crate::surface_wire::agent_needs_approval(actor)
    {
        return Ok(Reply::Themes {
            reply: ThemeReply::Refused(CallRefusal::PeopleOnly {
                why: "an agent installs a theme only after the user allows it on an approval card"
                    .to_owned(),
            }),
        });
    }
    let approved_remove = matches!(call, ThemeCall::Remove { .. })
        && actor.is_some()
        && !crate::surface_wire::agent_needs_approval(actor);
    let who = if approved_remove {
        Who::Person { base: None }
    } else {
        who_of(shared, actor, &call).await?
    };
    let layout = Layout {
        themes: shared
            .data
            .themes_dir()
            .map_err(|err| ipc(IpcErrorCode::Internal, err.to_string()))?,
        icons: shared
            .data
            .icon_themes_dir()
            .map_err(|err| ipc(IpcErrorCode::Internal, err.to_string()))?,
    };
    let reply = run(layout, who, call, Env::production()).await;
    Ok(Reply::Themes { reply })
}

enum Lookup {
    Session(SessionId),
    Project(ProjectId),
}

async fn who_of(
    shared: &Shared,
    actor: Option<SessionId>,
    call: &ThemeCall,
) -> Result<Who, IpcError> {
    let lookup = match (actor, call) {
        (Some(session), _) => Lookup::Session(session),
        (
            None,
            ThemeCall::Import {
                project: Some(project),
                ..
            },
        ) => Lookup::Project(*project),
        (None, _) => return Ok(Who::Person { base: None }),
    };
    let root = blocking(&shared.store, move |store| {
        let project = match lookup {
            Lookup::Session(session) => store.session_row(session)?.session.project,
            Lookup::Project(project) => project,
        };
        Ok(store
            .projects()?
            .into_iter()
            .find(|found| found.id == project)
            .map(|found| found.root))
    })
    .await
    .map_err(|err| ipc(IpcErrorCode::Store, err.to_string()))?;
    match (actor, root) {
        (Some(session), Some(root)) => Ok(Who::Agent { root, session }),
        (Some(session), None) => Err(ipc(
            IpcErrorCode::NoSuchSession,
            format!("no project for session #{}", session.0),
        )),
        (None, base) => Ok(Who::Person { base }),
    }
}

async fn off_thread<T: Send + 'static>(
    work: impl FnOnce() -> Result<T, CallRefusal> + Send + 'static,
) -> Result<T, CallRefusal> {
    tokio::task::spawn_blocking(work)
        .await
        .map_err(|err| failed("the theme work", err))?
}

async fn run(layout: Layout, who: Who, call: ThemeCall, env: Env) -> ThemeReply {
    let result = match call {
        ThemeCall::Search { query } => search(&env, query).await,
        ThemeCall::Install { id, kind } => install(layout, &env, id, kind).await,
        other => {
            let volume = Arc::clone(&env.volume);
            off_thread(move || local(&layout, &who, other, volume.as_ref())).await
        }
    };
    result.unwrap_or_else(ThemeReply::Refused)
}

fn local(
    layout: &Layout,
    who: &Who,
    call: ThemeCall,
    volume: &dyn Volume,
) -> Result<ThemeReply, CallRefusal> {
    match call {
        ThemeCall::List => Ok(ThemeReply::Themes(list_themes(layout))),
        ThemeCall::Get { name } => {
            get_theme(layout, &name).map(|view| ThemeReply::Theme(Box::new(view)))
        }
        ThemeCall::Icons => Ok(ThemeReply::IconSets(list_icons(layout))),
        ThemeCall::IconSet { name } => icon_set(layout, &name).map(ThemeReply::IconSet),
        ThemeCall::Import { path, kind, .. } => {
            let origin = who.origin();
            let path = resolve(who, &path)?;
            let fence = fence(who)?;
            let fence = fence.as_deref();
            let names = match kind {
                ThemeKind::Theme => import_themes(layout, volume, &origin, &path, fence)?,
                ThemeKind::Icons => import_icons(layout, volume, &origin, &path, fence)?,
            };
            Ok(ThemeReply::Imported { kind, names })
        }
        ThemeCall::Remove { name, kind } => {
            if matches!(who, Who::Agent { .. }) {
                return Err(CallRefusal::PeopleOnly {
                    why:
                        "an agent removes a theme only after the user allows it on an approval card"
                            .to_owned(),
                });
            }
            remove(layout, &name, kind)?;
            Ok(ThemeReply::Removed { kind, name })
        }
        ThemeCall::Search { .. } | ThemeCall::Install { .. } => {
            Err(failed("the call", "it needs the theme list"))
        }
    }
}

fn resolve(who: &Who, raw: &str) -> Result<PathBuf, CallRefusal> {
    let given = PathBuf::from(raw);
    match who {
        Who::Person { base } => {
            if given.is_absolute() {
                Ok(given)
            } else if let Some(base) = base {
                Ok(base.join(given))
            } else {
                Err(invalid("path", "give the full path of the file or folder"))
            }
        }
        Who::Agent { root, .. } => {
            let joined = if given.is_absolute() {
                given
            } else {
                root.join(given)
            };
            let canonical_root = root
                .canonicalize()
                .map_err(|err| failed("reading the project folder", err))?;
            let canonical = joined
                .canonicalize()
                .map_err(|_| invalid("path", format!("no such file or folder: {raw}")))?;
            if canonical.starts_with(&canonical_root) {
                Ok(canonical)
            } else {
                Err(outside_project())
            }
        }
    }
}

fn outside_project() -> CallRefusal {
    CallRefusal::PeopleOnly {
        why: "an agent can import only from inside its own project; this path is outside it"
            .to_owned(),
    }
}

fn fence(who: &Who) -> Result<Option<PathBuf>, CallRefusal> {
    match who {
        Who::Person { .. } => Ok(None),
        Who::Agent { root, .. } => root
            .canonicalize()
            .map(Some)
            .map_err(|err| failed("reading the project folder", err)),
    }
}

fn read_inside(
    fence: Option<&Path>,
    path: &Path,
    max: u64,
    what: &str,
) -> Result<Vec<u8>, CallRefusal> {
    let Some(root) = fence else {
        return read_capped(path, max, what);
    };
    let real = path
        .canonicalize()
        .map_err(|_| invalid("path", format!("no such file: {}", path.display())))?;
    if !real.starts_with(root) {
        return Err(outside_project());
    }
    read_capped(&real, max, what)
}

fn read_capped(path: &Path, max: u64, what: &str) -> Result<Vec<u8>, CallRefusal> {
    let file = File::open(path)
        .map_err(|err| invalid("path", format!("cannot read {}: {err}", path.display())))?;
    let mut bytes = Vec::new();
    file.take(max + 1)
        .read_to_end(&mut bytes)
        .map_err(|err| invalid("path", format!("cannot read {}: {err}", path.display())))?;
    if bytes.len() as u64 > max {
        return Err(CallRefusal::TooLarge {
            what: what.to_owned(),
            max_bytes: max,
        });
    }
    Ok(bytes)
}

fn json_files(dir: &Path, limit: usize) -> Vec<PathBuf> {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return Vec::new();
    };
    let mut files: Vec<PathBuf> = entries
        .filter_map(Result::ok)
        .filter(|entry| entry.file_type().is_ok_and(|kind| kind.is_file()))
        .map(|entry| entry.path())
        .filter(|path| {
            path.extension()
                .is_some_and(|ext| ext.eq_ignore_ascii_case("json"))
        })
        .collect();
    files.sort();
    files.truncate(limit);
    files
}

fn subdirs(dir: &Path, limit: usize) -> Vec<PathBuf> {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return Vec::new();
    };
    let mut dirs: Vec<PathBuf> = entries
        .filter_map(Result::ok)
        .filter(|entry| entry.file_type().is_ok_and(|kind| kind.is_dir()))
        .map(|entry| entry.path())
        .collect();
    dirs.sort();
    dirs.truncate(limit);
    dirs
}

fn dir_bytes(path: &Path) -> u64 {
    let Ok(meta) = std::fs::symlink_metadata(path) else {
        return 0;
    };
    if meta.is_file() {
        return meta.len();
    }
    if !meta.is_dir() {
        return 0;
    }
    std::fs::read_dir(path)
        .map(|entries| {
            entries
                .filter_map(Result::ok)
                .map(|entry| dir_bytes(&entry.path()))
                .sum()
        })
        .unwrap_or(0)
}

fn within_cap(
    layout: &Layout,
    volume: &dyn Volume,
    incoming: u64,
    replacing: u64,
) -> Result<(), CallRefusal> {
    if !volume.kept_free(&layout.themes) {
        return Ok(());
    }
    let used = dir_bytes(&layout.themes) + dir_bytes(&layout.icons);
    if used.saturating_sub(replacing) + incoming > C_DRIVE_CAP {
        return Err(failed(
            "the import",
            "the Forge data folder is on C: and themes plus icon sets there may not pass 50 MiB; remove a theme or icon set, or move the data folder to another drive",
        ));
    }
    Ok(())
}

fn write_atomic(path: &Path, bytes: &[u8]) -> Result<(), CallRefusal> {
    let staging = path.with_extension("json.tmp");
    std::fs::write(&staging, bytes)
        .and_then(|()| std::fs::rename(&staging, path))
        .map_err(|err| {
            let _ = std::fs::remove_file(&staging);
            failed("saving the theme", err)
        })
}

fn with_origin(bytes: &[u8], origin: &Origin) -> Result<Vec<u8>, CallRefusal> {
    let mut doc: Value =
        serde_json::from_slice(bytes).map_err(|err| invalid("path", err.to_string()))?;
    let marked = serde_json::to_value(origin).map_err(|err| failed("saving the theme", err))?;
    doc.as_object_mut()
        .ok_or_else(|| invalid("path", "the file is not a Zed theme family"))?
        .insert(ORIGIN_KEY.to_owned(), marked);
    serde_json::to_vec(&doc).map_err(|err| failed("saving the theme", err))
}

fn origin_of(doc: &Value) -> Origin {
    doc.get(ORIGIN_KEY)
        .and_then(|marked| serde_json::from_value(marked.clone()).ok())
        .unwrap_or(Origin::Person)
}

fn collect_names(
    results: impl Iterator<Item = Result<Vec<String>, CallRefusal>>,
) -> Result<Vec<String>, CallRefusal> {
    let mut names = Vec::new();
    let mut first = None;
    for result in results {
        match result {
            Ok(found) => names.extend(found),
            Err(err @ CallRefusal::Failed { .. }) => return Err(err),
            Err(err) => {
                first.get_or_insert(err);
            }
        }
    }
    if names.is_empty() {
        return Err(first.unwrap_or_else(|| invalid("path", "nothing to import there")));
    }
    Ok(names)
}

fn import_themes(
    layout: &Layout,
    volume: &dyn Volume,
    origin: &Origin,
    path: &Path,
    fence: Option<&Path>,
) -> Result<Vec<String>, CallRefusal> {
    if !path.is_dir() {
        let bytes = read_inside(fence, path, MAX_THEME_BYTES as u64, THEME_FILE)?;
        return store_family(layout, volume, &bytes, origin);
    }
    let mut files = json_files(path, MAX_FOLDER_FILES);
    if files.is_empty() {
        files = json_files(&path.join("themes"), MAX_FOLDER_FILES);
    }
    if files.is_empty() {
        return Err(invalid(
            "path",
            "the folder has no .json theme files (Zed keeps them in a themes folder)",
        ));
    }
    collect_names(files.iter().map(|file| {
        let bytes = read_inside(fence, file, MAX_THEME_BYTES as u64, THEME_FILE)?;
        store_family(layout, volume, &bytes, origin)
    }))
}

fn store_family(
    layout: &Layout,
    volume: &dyn Volume,
    bytes: &[u8],
    origin: &Origin,
) -> Result<Vec<String>, CallRefusal> {
    let family = parse_family(bytes).map_err(theme_error)?;
    let stored = with_origin(bytes, origin)?;
    if stored.len() > MAX_THEME_BYTES {
        return Err(CallRefusal::TooLarge {
            what: THEME_FILE.to_owned(),
            max_bytes: MAX_THEME_BYTES as u64,
        });
    }
    let target = layout.themes.join(format!("{}.json", slug(&family.name)));
    let replacing = dir_bytes(&target);
    if replacing == 0 && json_files(&layout.themes, MAX_THEME_FILES + 1).len() >= MAX_THEME_FILES {
        return Err(failed(
            "the import",
            format!("there are already {MAX_THEME_FILES} theme files; remove one first"),
        ));
    }
    within_cap(layout, volume, stored.len() as u64, replacing)?;
    write_atomic(&target, &stored)?;
    Ok(family
        .themes()
        .iter()
        .map(|theme| theme.name.clone())
        .collect())
}

fn named_paths(theme: &IconTheme) -> BTreeSet<String> {
    theme
        .files
        .values()
        .chain(theme.folder.iter())
        .chain(theme.folder_open.iter())
        .cloned()
        .collect()
}

fn read_svg(canonical_dir: &Path, rel: &str) -> Result<Option<Vec<u8>>, CallRefusal> {
    let Ok(real) = canonical_dir.join(rel).canonicalize() else {
        return Ok(None);
    };
    let is_svg = real
        .extension()
        .is_some_and(|ext| ext.eq_ignore_ascii_case("svg"));
    if !real.starts_with(canonical_dir) || !real.is_file() || !is_svg {
        return Ok(None);
    }
    let bytes = read_capped(&real, MAX_SVG_BYTES, "an icon file")?;
    let looks_like_svg = String::from_utf8_lossy(&bytes).contains("<svg");
    Ok(looks_like_svg.then_some(bytes))
}

fn import_icons(
    layout: &Layout,
    volume: &dyn Volume,
    origin: &Origin,
    dir: &Path,
    fence: Option<&Path>,
) -> Result<Vec<String>, CallRefusal> {
    if !dir.is_dir() {
        return Err(invalid(
            "path",
            "for icons give the icon set's folder, not a file",
        ));
    }
    let canonical = dir
        .canonicalize()
        .map_err(|err| failed("reading the icon set folder", err))?;
    let mut manifests = json_files(dir, MAX_MANIFESTS);
    if manifests.is_empty() {
        manifests = json_files(&dir.join("icon_themes"), MAX_MANIFESTS);
    }
    if manifests.is_empty() {
        return Err(invalid(
            "path",
            "the folder has no icon theme .json file (Zed keeps it in icon_themes)",
        ));
    }
    collect_names(manifests.iter().map(|manifest| {
        let bytes = read_inside(
            fence,
            manifest,
            MAX_THEME_BYTES as u64,
            "the icon set's manifest",
        )?;
        let theme = parse_icon_theme(&bytes).map_err(theme_error)?;
        let mut files = BTreeMap::new();
        let mut total = 0u64;
        for rel in named_paths(&theme) {
            let Some(svg) = read_svg(&canonical, &rel)? else {
                continue;
            };
            total += svg.len() as u64;
            if total > MAX_SET_BYTES {
                return Err(CallRefusal::TooLarge {
                    what: "the icon set".to_owned(),
                    max_bytes: MAX_SET_BYTES,
                });
            }
            files.insert(rel, svg);
        }
        store_icon_set(layout, volume, &bytes, &theme, files, origin).map(|name| vec![name])
    }))
}

fn store_icon_set(
    layout: &Layout,
    volume: &dyn Volume,
    manifest: &[u8],
    theme: &IconTheme,
    files: BTreeMap<String, Vec<u8>>,
    origin: &Origin,
) -> Result<String, CallRefusal> {
    let named = named_paths(theme);
    let files: BTreeMap<String, Vec<u8>> = files
        .into_iter()
        .filter(|(rel, _)| named.contains(rel))
        .collect();
    let total: u64 = files.values().map(|bytes| bytes.len() as u64).sum();
    if total > MAX_SET_BYTES {
        return Err(CallRefusal::TooLarge {
            what: "the icon set".to_owned(),
            max_bytes: MAX_SET_BYTES,
        });
    }
    if NamedList::IconThemes
        .builtins()
        .contains(&theme.name.as_str())
    {
        return Err(failed(
            "the import",
            format!(
                "`{}` is a name Forge uses itself; rename the set",
                theme.name
            ),
        ));
    }
    let stored = with_origin(manifest, origin)?;
    let target = layout.icons.join(slug(&theme.name));
    let replacing = dir_bytes(&target);
    if replacing == 0 && subdirs(&layout.icons, MAX_SETS + 1).len() >= MAX_SETS {
        return Err(failed(
            "the import",
            format!("there are already {MAX_SETS} icon sets; remove one first"),
        ));
    }
    within_cap(layout, volume, total + stored.len() as u64, replacing)?;
    let staging = layout.icons.join(format!(".staging-{}", slug(&theme.name)));
    let written = write_set(&staging, &stored, &files).and_then(|()| {
        if target.exists() {
            std::fs::remove_dir_all(&target)?;
        }
        std::fs::rename(&staging, &target)
    });
    if let Err(err) = written {
        let _ = std::fs::remove_dir_all(&staging);
        return Err(failed("saving the icon set", err));
    }
    Ok(theme.name.clone())
}

fn write_set(
    staging: &Path,
    manifest: &[u8],
    files: &BTreeMap<String, Vec<u8>>,
) -> std::io::Result<()> {
    let _ = std::fs::remove_dir_all(staging);
    std::fs::create_dir_all(staging)?;
    for (rel, bytes) in files {
        let path = staging.join(rel);
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent)?;
        }
        std::fs::write(path, bytes)?;
    }
    std::fs::write(staging.join(SET_MANIFEST), manifest)
}

fn rgb(colour: forge_themes::Rgb) -> Rgb {
    Rgb {
        r: colour.r,
        g: colour.g,
        b: colour.b,
        a: colour.a,
    }
}

fn rgb_map(map: &BTreeMap<String, forge_themes::Rgb>) -> BTreeMap<String, Rgb> {
    map.iter()
        .map(|(name, colour)| (name.clone(), rgb(*colour)))
        .collect()
}

fn installed_families(layout: &Layout) -> Vec<(Family, Origin)> {
    json_files(&layout.themes, MAX_THEME_FILES)
        .iter()
        .filter_map(|file| {
            let bytes = read_capped(file, MAX_THEME_BYTES as u64, THEME_FILE).ok()?;
            let family = parse_family(&bytes).ok()?;
            let origin = serde_json::from_slice::<Value>(&bytes)
                .map(|doc| origin_of(&doc))
                .unwrap_or(Origin::Person);
            Some((family, origin))
        })
        .collect()
}

fn row_of(family: &Family, theme: &ZedTheme, origin: &Origin) -> ThemeRow {
    ThemeRow {
        name: theme.name.clone(),
        family: family.name.clone(),
        appearance: match theme.appearance {
            forge_themes::Appearance::Dark => Appearance::Dark,
            forge_themes::Appearance::Light => Appearance::Light,
        },
        author: Some(family.author.clone()).filter(|author| !author.is_empty()),
        strip: strip(theme).map(rgb),
        origin: origin.clone(),
    }
}

fn list_themes(layout: &Layout) -> Vec<ThemeRow> {
    installed_families(layout)
        .iter()
        .flat_map(|(family, origin)| {
            family
                .themes()
                .iter()
                .map(|theme| row_of(family, theme, origin))
        })
        .collect()
}

fn get_theme(layout: &Layout, name: &str) -> Result<ThemeView, CallRefusal> {
    for (family, origin) in installed_families(layout) {
        if let Some(theme) = family.themes().iter().find(|theme| theme.name == name) {
            let found = tokens(theme);
            return Ok(ThemeView {
                row: row_of(&family, theme, &origin),
                tokens: ThemeTokens {
                    colors: rgb_map(&found.colors),
                    syntax: rgb_map(&found.syntax),
                    ansi: rgb_map(&found.ansi),
                },
            });
        }
    }
    if NamedList::Themes.builtins().contains(&name) {
        return Err(not_found(format!(
            "theme `{name}` as a file: it is built into Forge"
        )));
    }
    Err(not_found(format!("theme `{name}`")))
}

struct FoundSet {
    dir: PathBuf,
    theme: IconTheme,
    author: Option<String>,
    origin: Origin,
}

fn installed_sets(layout: &Layout) -> Vec<FoundSet> {
    subdirs(&layout.icons, MAX_SETS)
        .into_iter()
        .filter_map(|dir| {
            json_files(&dir, MAX_MANIFESTS).iter().find_map(|manifest| {
                let bytes = read_capped(manifest, MAX_THEME_BYTES as u64, THEME_FILE).ok()?;
                let theme = parse_icon_theme(&bytes).ok()?;
                let doc: Value = serde_json::from_slice(&bytes).ok()?;
                Some(FoundSet {
                    dir: dir.clone(),
                    theme,
                    author: doc
                        .get("author")
                        .and_then(Value::as_str)
                        .filter(|author| !author.is_empty())
                        .map(str::to_owned),
                    origin: origin_of(&doc),
                })
            })
        })
        .collect()
}

fn list_icons(layout: &Layout) -> Vec<IconSetRow> {
    installed_sets(layout)
        .into_iter()
        .map(|set| IconSetRow {
            name: set.theme.name.clone(),
            author: set.author,
            icons: u32::try_from(set.theme.files.len()).unwrap_or(u32::MAX),
            bytes: dir_bytes(&set.dir),
            origin: set.origin,
        })
        .collect()
}

fn icon_set(layout: &Layout, name: &str) -> Result<IconSetView, CallRefusal> {
    let set = installed_sets(layout)
        .into_iter()
        .find(|set| set.theme.name == name)
        .ok_or_else(|| not_found(format!("icon set `{name}`")))?;
    let under = |rel: &String| set.dir.join(rel);
    Ok(IconSetView {
        name: set.theme.name.clone(),
        files: set
            .theme
            .files
            .iter()
            .map(|(key, rel)| (key.clone(), under(rel)))
            .collect(),
        suffixes: set.theme.suffixes.clone(),
        stems: set.theme.stems.clone(),
        folder: set.theme.folder.as_ref().map(under),
        folder_open: set.theme.folder_open.as_ref().map(under),
    })
}

fn remove(layout: &Layout, name: &str, kind: ThemeKind) -> Result<(), CallRefusal> {
    match kind {
        ThemeKind::Icons => {
            let set = installed_sets(layout)
                .into_iter()
                .find(|set| set.theme.name == name)
                .ok_or_else(|| not_found(format!("icon set `{name}`")))?;
            std::fs::remove_dir_all(&set.dir).map_err(|err| failed("removing the icon set", err))
        }
        ThemeKind::Theme => remove_theme(layout, name),
    }
}

fn remove_theme(layout: &Layout, name: &str) -> Result<(), CallRefusal> {
    let files = json_files(&layout.themes, MAX_THEME_FILES);
    let mut family_match = None;
    for file in &files {
        let Ok(bytes) = read_capped(file, MAX_THEME_BYTES as u64, THEME_FILE) else {
            continue;
        };
        let Ok(family) = parse_family(&bytes) else {
            continue;
        };
        let Some(index) = family.themes().iter().position(|theme| theme.name == name) else {
            if family.name == name {
                family_match = Some(file);
            }
            continue;
        };
        if family.themes().len() == 1 {
            return std::fs::remove_file(file).map_err(|err| failed("removing the theme", err));
        }
        let mut doc: Value =
            serde_json::from_slice(&bytes).map_err(|err| failed("removing the theme", err))?;
        if let Some(list) = doc.get_mut("themes").and_then(Value::as_array_mut) {
            list.remove(index);
        }
        let rewritten =
            serde_json::to_vec(&doc).map_err(|err| failed("removing the theme", err))?;
        return write_atomic(file, &rewritten);
    }
    match family_match {
        Some(file) => std::fs::remove_file(file).map_err(|err| failed("removing the theme", err)),
        None if NamedList::Themes.builtins().contains(&name) => Err(invalid(
            "name",
            format!("`{name}` is built into Forge and cannot be removed"),
        )),
        None => Err(not_found(format!("theme `{name}`"))),
    }
}

async fn search(env: &Env, query: String) -> Result<ThemeReply, CallRefusal> {
    let asked = tokio::time::timeout(SEARCH_WAIT, env.store.search(&query)).await;
    let mut rows: Vec<StoreRow> = match asked {
        Ok(Ok(rows)) => rows,
        Ok(Err(err)) => return Err(store_failure(err)),
        Err(_) => return Err(failed(STORE_NAME, "no answer in 15 s")),
    };
    rows.truncate(MAX_FOUND);
    Ok(ThemeReply::Found(rows))
}

fn store_failure(err: SourceError) -> CallRefusal {
    failed(STORE_NAME, err)
}

async fn install(
    layout: Layout,
    env: &Env,
    id: String,
    kind: ThemeKind,
) -> Result<ThemeReply, CallRefusal> {
    let asked = tokio::time::timeout(INSTALL_WAIT, env.store.download(&id, kind)).await;
    let download = match asked {
        Ok(Ok(download)) => download,
        Ok(Err(err)) => return Err(store_failure(err)),
        Err(_) => return Err(failed(STORE_NAME, "no answer in 25 s")),
    };
    if download.bytes() > MAX_DOWNLOAD_BYTES {
        return Err(CallRefusal::TooLarge {
            what: "the download".to_owned(),
            max_bytes: MAX_DOWNLOAD_BYTES as u64,
        });
    }
    let volume = Arc::clone(&env.volume);
    let names = off_thread(move || match (kind, download) {
        (ThemeKind::Theme, Download::Themes(files)) => collect_names(
            files
                .iter()
                .map(|bytes| store_family(&layout, volume.as_ref(), bytes, &Origin::Store)),
        ),
        (ThemeKind::Icons, Download::Icons { manifest, files }) => {
            let theme = parse_icon_theme(&manifest).map_err(theme_error)?;
            let files = files.into_iter().collect();
            store_icon_set(
                &layout,
                volume.as_ref(),
                &manifest,
                &theme,
                files,
                &Origin::Store,
            )
            .map(|name| vec![name])
        }
        (ThemeKind::Theme, Download::Icons { .. }) | (ThemeKind::Icons, Download::Themes(_)) => {
            Err(failed(STORE_NAME, "it sent the other kind of download"))
        }
    })
    .await?;
    Ok(ThemeReply::Installed { kind, names })
}
