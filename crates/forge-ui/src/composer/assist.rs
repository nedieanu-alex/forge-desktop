use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::sync::{Arc, mpsc};

use egui::text::{CCursor, CCursorRange, LayoutJob, TextFormat};
use egui::{Color32, CornerRadius, Frame, Key, Margin, Modifiers, Sense, Stroke, StrokeKind, Ui};

use crate::drive::{AgentControl, agent_list};
use crate::icons::{self, Icon};
use crate::theme::{Theme, font_regular, font_semibold};

pub const FILE_ROWS: usize = 5;
pub const COMMAND_ROWS: usize = 8;
const MAX_FILES: usize = 20_000;
const MAX_DEPTH: usize = 10;
const RECENT_MAX: usize = 8;
const FILES_WIDTH: f32 = 420.0;
const COMMANDS_WIDTH: f32 = 520.0;
const NAME_WIDTH: f32 = 116.0;
const SOURCES_ID: &str = "forge.assist.sources";
const REFRESH_ID: &str = "forge.assist.refresh";

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FileEntry {
    pub path: String,
    pub dir: bool,
    lower: String,
}

impl FileEntry {
    pub fn new(path: &str, dir: bool) -> Self {
        Self {
            path: path.to_owned(),
            dir,
            lower: path.to_ascii_lowercase(),
        }
    }

    fn name_start(&self) -> usize {
        self.path
            .trim_end_matches('/')
            .rfind('/')
            .map_or(0, |at| at + 1)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Origin {
    Builtin,
    ProjectCommand,
    ProjectSkill,
    UserSkill,
    PackSkill,
}

impl Origin {
    fn tag(self) -> &'static str {
        match self {
            Origin::Builtin => "built-in",
            Origin::ProjectCommand => "command · project",
            Origin::ProjectSkill => "skill · project",
            Origin::UserSkill => "skill · user",
            Origin::PackSkill => "skill · pack",
        }
    }

    fn group(self) -> Group {
        match self {
            Origin::Builtin | Origin::ProjectCommand => Group::Commands,
            Origin::ProjectSkill | Origin::UserSkill | Origin::PackSkill => Group::Skills,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Group {
    Commands,
    Skills,
}

impl Group {
    fn title(self) -> &'static str {
        match self {
            Group::Commands => "Commands",
            Group::Skills => "Skills",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ForgeCommand {
    Plan,
    Build,
    Ask,
    Goal,
    Rewind,
    Stop,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CommandEntry {
    pub name: String,
    pub description: String,
    pub origin: Origin,
    pub forge: Option<ForgeCommand>,
}

pub fn builtin_commands() -> Vec<CommandEntry> {
    let make = |name: &str, description: &str, forge| CommandEntry {
        name: name.to_owned(),
        description: description.to_owned(),
        origin: Origin::Builtin,
        forge: Some(forge),
    };
    vec![
        make(
            "plan",
            "Switch this session to Plan mode",
            ForgeCommand::Plan,
        ),
        make(
            "build",
            "Switch this session to Build mode",
            ForgeCommand::Build,
        ),
        make("ask", "Switch this session to Ask mode", ForgeCommand::Ask),
        make("goal", "Set a goal for this session", ForgeCommand::Goal),
        make(
            "rewind",
            "Rewind the files to the last checkpoint",
            ForgeCommand::Rewind,
        ),
        make("stop", "Stop the running turn", ForgeCommand::Stop),
    ]
}

#[derive(Debug, Default)]
pub struct Scan {
    pub files: Vec<FileEntry>,
    pub commands: Vec<CommandEntry>,
}

fn frontmatter_value(text: &str, key: &str) -> Option<String> {
    let mut lines = text.lines();
    if lines.next()?.trim() != "---" {
        return None;
    }
    for line in lines {
        if line.trim() == "---" {
            break;
        }
        if let Some(rest) = line.strip_prefix(key)
            && let Some(value) = rest.strip_prefix(':')
        {
            let value = value.trim().trim_matches(['"', '\'']);
            return (!value.is_empty()).then(|| value.to_owned());
        }
    }
    None
}

fn first_line(text: &str) -> String {
    let body = match text.strip_prefix("---") {
        Some(rest) => rest.split_once("\n---").map_or("", |(_, tail)| tail),
        None => text,
    };
    body.lines()
        .map(|line| line.trim().trim_start_matches('#').trim())
        .find(|line| !line.is_empty())
        .unwrap_or("")
        .to_owned()
}

fn read_head(path: &Path) -> Option<String> {
    use std::io::Read;
    let mut buffer = vec![0_u8; 4096];
    let read = std::fs::File::open(path).ok()?.read(&mut buffer).ok()?;
    buffer.truncate(read);
    Some(String::from_utf8_lossy(&buffer).into_owned())
}

fn clip(text: String, chars: usize) -> String {
    match text.char_indices().nth(chars) {
        Some((at, _)) => text[..at].to_owned(),
        None => text,
    }
}

fn scan_commands(root: &Path) -> Vec<CommandEntry> {
    let mut found = Vec::new();
    if let Ok(read) = std::fs::read_dir(root.join(".claude").join("skills")) {
        for entry in read.flatten() {
            let folder = entry.file_name().to_string_lossy().into_owned();
            let Some(text) = read_head(&entry.path().join("SKILL.md")) else {
                continue;
            };
            found.push(CommandEntry {
                name: frontmatter_value(&text, "name").unwrap_or(folder),
                description: clip(
                    frontmatter_value(&text, "description").unwrap_or_else(|| first_line(&text)),
                    200,
                ),
                origin: Origin::ProjectSkill,
                forge: None,
            });
        }
    }
    if let Ok(read) = std::fs::read_dir(root.join(".claude").join("commands")) {
        for entry in read.flatten() {
            let path = entry.path();
            if path.extension().and_then(|ext| ext.to_str()) != Some("md") {
                continue;
            }
            let Some(stem) = path.file_stem().map(|s| s.to_string_lossy().into_owned()) else {
                continue;
            };
            let text = read_head(&path).unwrap_or_default();
            found.push(CommandEntry {
                name: stem,
                description: clip(
                    frontmatter_value(&text, "description").unwrap_or_else(|| first_line(&text)),
                    200,
                ),
                origin: Origin::ProjectCommand,
                forge: None,
            });
        }
    }
    found.sort_by(|a, b| a.name.cmp(&b.name));
    found
}

fn scan_files(root: &Path) -> Vec<FileEntry> {
    let walk = ignore::WalkBuilder::new(root)
        .max_depth(Some(MAX_DEPTH))
        .require_git(false)
        .filter_entry(|entry| {
            !matches!(
                entry.file_name().to_str(),
                Some("node_modules" | "target" | ".git")
            )
        })
        .build();
    let mut files = Vec::new();
    for entry in walk.flatten() {
        if files.len() >= MAX_FILES {
            break;
        }
        let Ok(relative) = entry.path().strip_prefix(root) else {
            continue;
        };
        let text = relative.to_string_lossy().replace('\\', "/");
        if text.is_empty() {
            continue;
        }
        let dir = entry.file_type().is_some_and(|kind| kind.is_dir());
        files.push(FileEntry::new(&text, dir));
    }
    files.sort_by(|a, b| {
        let depth = |entry: &FileEntry| entry.path.matches('/').count();
        depth(a).cmp(&depth(b)).then_with(|| a.path.cmp(&b.path))
    });
    files
}

pub fn scan_project(root: &Path) -> Scan {
    Scan {
        files: scan_files(root),
        commands: scan_commands(root),
    }
}

#[derive(Clone, Default)]
pub struct Sources {
    pub scan: Arc<Scan>,
    pub skills: Arc<Vec<CommandEntry>>,
    pub open: Vec<String>,
}

pub fn provide(ctx: &egui::Context, sources: Sources) {
    ctx.data_mut(|data| data.insert_temp(egui::Id::NULL.with(SOURCES_ID), sources));
}

fn sources(ctx: &egui::Context) -> Sources {
    ctx.data(|data| data.get_temp::<Sources>(egui::Id::NULL.with(SOURCES_ID)))
        .unwrap_or_default()
}

pub fn take_refresh(ctx: &egui::Context) -> bool {
    ctx.data_mut(|data| data.remove_temp::<bool>(egui::Id::NULL.with(REFRESH_ID)))
        .unwrap_or(false)
}

#[derive(Default)]
pub struct ProjectAssist {
    root: Option<PathBuf>,
    scan: Arc<Scan>,
    skills: Arc<Vec<CommandEntry>>,
    rx: Option<mpsc::Receiver<(PathBuf, Scan)>>,
}

impl ProjectAssist {
    pub fn tick(&mut self, root: Option<&Path>, refresh: bool) {
        if let Some(rx) = &self.rx
            && let Ok((scanned, scan)) = rx.try_recv()
        {
            self.rx = None;
            if self.root.as_deref() == Some(scanned.as_path()) {
                self.scan = Arc::new(scan);
            }
        }
        let changed = self.root.as_deref() != root;
        if changed {
            self.root = root.map(Path::to_path_buf);
            self.scan = Arc::default();
            self.rx = None;
        }
        let Some(root) = root else {
            return;
        };
        if (changed || refresh) && self.rx.is_none() {
            let (tx, rx) = mpsc::channel();
            let walk = root.to_path_buf();
            let spawned = std::thread::Builder::new()
                .name("forge-assist-scan".to_owned())
                .spawn(move || {
                    let scan = scan_project(&walk);
                    let _ = tx.send((walk, scan));
                });
            if spawned.is_ok() {
                self.rx = Some(rx);
            }
        }
    }

    pub fn set_skills(&mut self, skills: Vec<CommandEntry>) {
        self.skills = Arc::new(skills);
    }

    pub fn busy(&self) -> bool {
        self.rx.is_some()
    }

    pub fn publish(&self, ctx: &egui::Context, open: Vec<String>) {
        provide(
            ctx,
            Sources {
                scan: Arc::clone(&self.scan),
                skills: Arc::clone(&self.skills),
                open,
            },
        );
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FileHit {
    pub path: String,
    pub dir: bool,
    pub open: bool,
    pub matched: Option<(usize, usize)>,
}

pub fn file_hits(
    sources: &Sources,
    recent: &[String],
    query: &str,
    cap: usize,
) -> (Vec<FileHit>, usize) {
    let open: HashSet<&str> = sources.open.iter().map(String::as_str).collect();
    let recent_rank = |path: &str| recent.iter().position(|known| known == path);
    let open_rank = |path: &str| sources.open.iter().position(|known| known == path);
    let q = query.to_ascii_lowercase();
    let mut scored: Vec<(u8, usize, usize, usize, &FileEntry)> = Vec::new();
    let mut total = 0;
    for entry in &sources.scan.files {
        let rank = if q.is_empty() {
            3
        } else if let Some(at) = entry.lower.find(&q) {
            if at >= entry.name_start() && entry.lower[entry.name_start()..].starts_with(&q) {
                0
            } else if at >= entry.name_start() {
                1
            } else {
                2
            }
        } else {
            continue;
        };
        total += 1;
        let wanted = open_rank(&entry.path).is_some() || recent_rank(&entry.path).is_some();
        if q.is_empty() && !wanted && scored.len() >= cap * 4 {
            continue;
        }
        scored.push((
            rank,
            open_rank(&entry.path).unwrap_or(usize::MAX),
            recent_rank(&entry.path).unwrap_or(usize::MAX),
            entry.path.len(),
            entry,
        ));
    }
    scored.sort_by_key(|row| (row.1 == usize::MAX, row.0, row.1, row.2, row.3));
    let hits = scored
        .into_iter()
        .take(cap)
        .map(|(_, _, _, _, entry)| FileHit {
            path: if entry.dir && !entry.path.ends_with('/') {
                format!("{}/", entry.path)
            } else {
                entry.path.clone()
            },
            dir: entry.dir,
            open: open.contains(entry.path.as_str()),
            matched: (!q.is_empty())
                .then(|| entry.lower.find(&q).map(|at| (at, at + q.len())))
                .flatten(),
        })
        .collect();
    (hits, total)
}

pub fn command_hits(
    skills: &[CommandEntry],
    scan: &[CommandEntry],
    forge_available: impl Fn(ForgeCommand) -> bool,
    query: &str,
    cap: usize,
) -> Vec<CommandEntry> {
    let q = query.to_ascii_lowercase();
    let mut seen = HashSet::new();
    let mut all: Vec<CommandEntry> = Vec::new();
    let builtin = builtin_commands()
        .into_iter()
        .filter(|entry| entry.forge.is_some_and(&forge_available));
    for entry in builtin
        .chain(scan.iter().cloned())
        .chain(skills.iter().cloned())
    {
        if !seen.insert(entry.name.clone()) {
            continue;
        }
        let name = entry.name.to_ascii_lowercase();
        let keep = q.is_empty()
            || name.contains(&q)
            || entry.description.to_ascii_lowercase().contains(&q);
        if keep {
            all.push(entry);
        }
    }
    all.sort_by_key(|entry| {
        let name = entry.name.to_ascii_lowercase();
        (
            entry.origin.group() as u8,
            !q.is_empty() && !name.starts_with(&q),
            entry.origin as u8,
            name,
        )
    });
    all.truncate(cap);
    all
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    At,
    Slash,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Opened {
    pub kind: Kind,
    pub anchor: usize,
    pub query: String,
}

#[derive(Clone, Debug)]
pub enum Row {
    File(FileHit),
    Command(CommandEntry),
}

#[derive(Default)]
pub struct AssistState {
    pub opened: Option<Opened>,
    dismissed: Option<(Kind, usize)>,
    pub selected: usize,
    pub recent: Vec<String>,
    input: Option<egui::Id>,
    cursor: usize,
    pub rows: Vec<Row>,
    total: usize,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Picked {
    Forge(ForgeCommand),
}

fn byte_of(text: &str, chars: usize) -> usize {
    text.char_indices()
        .nth(chars)
        .map_or(text.len(), |(at, _)| at)
}

fn set_cursor(ctx: &egui::Context, id: egui::Id, at: usize) {
    let mut state = egui::TextEdit::load_state(ctx, id).unwrap_or_default();
    state
        .cursor
        .set_char_range(Some(CCursorRange::one(CCursor::new(at))));
    state.store(ctx, id);
    ctx.request_repaint();
}

impl AssistState {
    pub fn is_open(&self) -> bool {
        self.opened.is_some() && !self.rows.is_empty()
    }

    fn token(draft: &str, cursor: usize) -> Option<Opened> {
        let chars: Vec<char> = draft.chars().collect();
        let cursor = cursor.min(chars.len());
        if chars.first() == Some(&'/') && !chars[..cursor].iter().any(|c| c.is_whitespace()) {
            return Some(Opened {
                kind: Kind::Slash,
                anchor: 0,
                query: chars[1..cursor].iter().collect(),
            });
        }
        let mut start = cursor;
        while start > 0 && !chars[start - 1].is_whitespace() {
            start -= 1;
        }
        (chars.get(start) == Some(&'@') && start < cursor).then(|| Opened {
            kind: Kind::At,
            anchor: start,
            query: chars[start + 1..cursor].iter().collect(),
        })
    }

    pub fn consume_keys(
        &mut self,
        ctx: &egui::Context,
        draft: &mut String,
        forge_available: &dyn Fn(ForgeCommand) -> bool,
    ) -> Option<Picked> {
        let opened = self.opened.clone()?;
        if self.rows.is_empty() {
            return None;
        }
        let count = self.rows.len();
        let (down, up, enter, tab, escape) = ctx.input_mut(|input| {
            (
                input.consume_key(Modifiers::NONE, Key::ArrowDown),
                input.consume_key(Modifiers::NONE, Key::ArrowUp),
                input.consume_key(Modifiers::NONE, Key::Enter),
                input.consume_key(Modifiers::NONE, Key::Tab),
                input.consume_key(Modifiers::NONE, Key::Escape),
            )
        });
        if down {
            self.selected = (self.selected + 1) % count;
        }
        if up {
            self.selected = (self.selected + count - 1) % count;
        }
        if escape {
            self.dismissed = Some((opened.kind, opened.anchor));
            self.opened = None;
            self.rows.clear();
        }
        if enter || tab {
            return self.pick(ctx, draft, self.selected, forge_available);
        }
        None
    }

    pub fn pick(
        &mut self,
        ctx: &egui::Context,
        draft: &mut String,
        index: usize,
        forge_available: &dyn Fn(ForgeCommand) -> bool,
    ) -> Option<Picked> {
        let opened = self.opened.clone()?;
        let row = self.rows.get(index)?.clone();
        let from = byte_of(draft, opened.anchor);
        let to = byte_of(draft, self.cursor.max(opened.anchor));
        let (insert, picked) = match row {
            Row::File(hit) => {
                let tail = if hit.dir { "" } else { " " };
                self.recent.retain(|known| known != &hit.path);
                if !hit.dir {
                    self.recent.insert(0, hit.path.clone());
                    self.recent.truncate(RECENT_MAX);
                }
                (format!("@{}{tail}", hit.path), None)
            }
            Row::Command(entry) => match entry.forge.filter(|forge| forge_available(*forge)) {
                Some(forge) => (String::new(), Some(Picked::Forge(forge))),
                None => (format!("/{} ", entry.name), None),
            },
        };
        draft.replace_range(from..to, &insert);
        let end = opened.anchor + insert.chars().count();
        if let Some(id) = self.input {
            set_cursor(ctx, id, end);
        }
        self.cursor = end;
        self.opened = None;
        self.rows.clear();
        self.dismissed = None;
        picked
    }

    pub fn track(
        &mut self,
        ctx: &egui::Context,
        draft: &str,
        input: &egui::Response,
        forge_available: &dyn Fn(ForgeCommand) -> bool,
    ) {
        self.input = Some(input.id);
        if !input.has_focus() {
            return;
        }
        let cursor = egui::TextEdit::load_state(ctx, input.id)
            .and_then(|state| state.cursor.char_range())
            .map_or_else(|| draft.chars().count(), |range| range.primary.index.into());
        self.cursor = cursor;
        let token = Self::token(draft, cursor);
        let Some(token) = token else {
            self.opened = None;
            self.dismissed = None;
            self.rows.clear();
            return;
        };
        if self.dismissed == Some((token.kind, token.anchor)) {
            self.opened = None;
            self.rows.clear();
            return;
        }
        let fresh = self.opened.as_ref().is_none_or(|open| {
            open.kind != token.kind || open.anchor != token.anchor || open.query != token.query
        });
        if self
            .opened
            .as_ref()
            .is_none_or(|open| open.kind != token.kind || open.anchor != token.anchor)
        {
            ctx.data_mut(|data| data.insert_temp(egui::Id::NULL.with(REFRESH_ID), true));
        }
        if fresh {
            self.selected = 0;
        }
        let all = sources(ctx);
        match token.kind {
            Kind::At => {
                let (hits, total) = file_hits(&all, &self.recent, &token.query, FILE_ROWS);
                self.rows = hits.into_iter().map(Row::File).collect();
                self.total = total;
            }
            Kind::Slash => {
                let hits = command_hits(
                    &all.skills,
                    &all.scan.commands,
                    forge_available,
                    &token.query,
                    COMMAND_ROWS,
                );
                self.total = hits.len();
                self.rows = hits.into_iter().map(Row::Command).collect();
            }
        }
        self.selected = self.selected.min(self.rows.len().saturating_sub(1));
        self.opened = Some(token);
    }
}

fn key_cap(ui: &mut Ui, theme: &Theme, text: &str, tail: &str) {
    let c = theme.colors;
    Frame::new()
        .fill(c.seg_bg)
        .stroke(Stroke::new(1.0, c.border_strong))
        .corner_radius(CornerRadius::same(4))
        .inner_margin(Margin::symmetric(5, 0))
        .show(ui, |ui| {
            ui.label(
                egui::RichText::new(text)
                    .font(egui::FontId::monospace(theme.text.micro))
                    .color(c.text_muted),
            );
        });
    ui.label(
        egui::RichText::new(tail)
            .font(font_regular(theme.text.meta))
            .color(c.text_muted),
    );
}

fn tag(ui: &mut Ui, theme: &Theme, text: &str) {
    let c = theme.colors;
    Frame::new()
        .fill(c.surface)
        .stroke(Stroke::new(1.0, c.border_strong))
        .corner_radius(CornerRadius::same(theme.radii.r6))
        .inner_margin(Margin::symmetric(6, 0))
        .show(ui, |ui| {
            ui.label(
                egui::RichText::new(text)
                    .font(font_regular(theme.text.micro))
                    .color(c.text_2),
            );
        });
}

fn row_icon(ui: &Ui, theme: &Theme, rect: egui::Rect, icon: Icon) {
    let side = theme.sizes.icon_small;
    icon.paint(
        ui,
        egui::Rect::from_center_size(rect.center(), egui::vec2(side, side)),
        theme.colors.text_muted,
    );
}

fn file_name_job(theme: &Theme, hit: &FileHit, colour: Color32, strong: Color32) -> LayoutJob {
    let mut job = LayoutJob::default();
    let mono = egui::FontId::monospace(theme.text.mono);
    let plain = TextFormat::simple(mono.clone(), colour);
    match hit
        .matched
        .filter(|(from, to)| *to <= hit.path.len() && from < to)
    {
        Some((from, to)) if hit.path.is_char_boundary(from) && hit.path.is_char_boundary(to) => {
            job.append(&hit.path[..from], 0.0, plain.clone());
            job.append(
                &hit.path[from..to],
                0.0,
                TextFormat::simple(font_semibold(theme.text.mono), strong),
            );
            job.append(&hit.path[to..], 0.0, plain);
        }
        _ => job.append(&hit.path, 0.0, plain),
    }
    job.wrap = egui::text::TextWrapping {
        max_width: 0.0,
        max_rows: 1,
        break_anywhere: true,
        overflow_character: Some('…'),
    };
    job
}

pub struct Shown {
    pub clicked: Option<usize>,
}

pub fn show_popup(
    ctx: &egui::Context,
    theme: &Theme,
    state: &mut AssistState,
    anchor: egui::Pos2,
    max_width: f32,
) -> Shown {
    let mut shown = Shown { clicked: None };
    let Some(opened) = state.opened.clone() else {
        return shown;
    };
    if state.rows.is_empty() {
        return shown;
    }
    let c = theme.colors;
    let width = match opened.kind {
        Kind::At => FILES_WIDTH,
        Kind::Slash => COMMANDS_WIDTH,
    }
    .min(max_width);
    let rows = state.rows.clone();
    let selected = state.selected;
    let total = state.total;
    let shown_count = rows.len();
    crate::kit::popup_area(egui::Id::NULL.with("forge.assist.popup"))
        .fixed_pos(anchor)
        .pivot(egui::Align2::LEFT_BOTTOM)
        .show(ctx, |ui| {
            Frame::new()
                .fill(c.surface_2)
                .stroke(Stroke::new(1.0, c.border_focus))
                .corner_radius(CornerRadius::same(theme.radii.r10))
                .inner_margin(Margin::same(theme.space.s6 as i8))
                .shadow(egui::epaint::Shadow {
                    offset: [0, 12],
                    blur: 32,
                    spread: 0,
                    color: c.shadow,
                })
                .show(ui, |ui| {
                    ui.set_width(width - 14.0);
                    ui.spacing_mut().item_spacing.y = 0.0;
                    agent_list(ui, ui.scope_id().with("assist"), rows.len(), 0, rows.len());
                    if opened.kind == Kind::At {
                        let (rect, _) = ui.allocate_exact_size(
                            egui::vec2(ui.available_width(), theme.text.small + 8.0),
                            Sense::hover(),
                        );
                        ui.painter().text(
                            rect.left_center() + egui::vec2(8.0, 0.0),
                            egui::Align2::LEFT_CENTER,
                            "Files",
                            font_semibold(theme.text.micro),
                            c.text_muted,
                        );
                        ui.painter().text(
                            rect.right_center() - egui::vec2(8.0, 0.0),
                            egui::Align2::RIGHT_CENTER,
                            format!("{shown_count} of {total}"),
                            font_regular(theme.text.meta),
                            c.text_muted,
                        );
                    }
                    let mut group = None;
                    for (index, row) in rows.iter().enumerate() {
                        if let Row::Command(entry) = row
                            && group != Some(entry.origin.group())
                        {
                            group = Some(entry.origin.group());
                            let (rect, _) = ui.allocate_exact_size(
                                egui::vec2(ui.available_width(), theme.text.small + 8.0),
                                Sense::hover(),
                            );
                            ui.painter().text(
                                rect.left_center() + egui::vec2(8.0, 0.0),
                                egui::Align2::LEFT_CENTER,
                                entry.origin.group().title(),
                                font_semibold(theme.text.micro),
                                c.text_muted,
                            );
                        }
                        let (rect, response) = ui.allocate_exact_size(
                            egui::vec2(ui.available_width(), theme.sizes.small_btn),
                            Sense::click(),
                        );
                        let active = index == selected;
                        if active {
                            ui.painter().rect(
                                rect,
                                CornerRadius::same(theme.radii.r7),
                                c.hover_strong,
                                Stroke::NONE,
                                StrokeKind::Inside,
                            );
                        } else if response.hovered() {
                            ui.painter().rect(
                                rect,
                                CornerRadius::same(theme.radii.r7),
                                c.hover,
                                Stroke::NONE,
                                StrokeKind::Inside,
                            );
                        }
                        let ink = if active { c.text_strong } else { c.text_2 };
                        let mut child = ui.new_child(
                            egui::UiBuilder::new()
                                .max_rect(rect.shrink2(egui::vec2(8.0, 0.0)))
                                .layout(egui::Layout::left_to_right(egui::Align::Center)),
                        );
                        child.spacing_mut().item_spacing.x = 9.0;
                        match row {
                            Row::File(hit) => {
                                let (icon_rect, _) = child.allocate_exact_size(
                                    egui::vec2(theme.sizes.icon_small, rect.height()),
                                    Sense::hover(),
                                );
                                row_icon(
                                    &child,
                                    theme,
                                    icon_rect,
                                    if hit.dir {
                                        icons::PROJECT
                                    } else {
                                        icons::EXPLORER
                                    },
                                );
                                let dir_text = if hit.dir {
                                    "folder".to_owned()
                                } else {
                                    hit.path
                                        .rsplit_once('/')
                                        .map_or(String::new(), |(dir, _)| dir.to_owned())
                                };
                                let right = child.available_width() * 0.4;
                                let name_room = (child.available_width() - right - 9.0).max(40.0);
                                let mut job = file_name_job(theme, hit, ink, c.text_strong);
                                job.wrap.max_width = name_room;
                                let galley = child.painter().layout_job(job);
                                let (name_rect, _) = child.allocate_exact_size(
                                    egui::vec2(name_room, rect.height()),
                                    Sense::hover(),
                                );
                                child.painter().galley(
                                    egui::pos2(
                                        name_rect.left(),
                                        name_rect.center().y - galley.size().y / 2.0,
                                    ),
                                    galley,
                                    ink,
                                );
                                child.with_layout(
                                    egui::Layout::right_to_left(egui::Align::Center),
                                    |ui| {
                                        let mut job = LayoutJob::simple_singleline(
                                            dir_text,
                                            font_regular(theme.text.meta),
                                            c.text_muted,
                                        );
                                        job.wrap = egui::text::TextWrapping {
                                            max_width: right,
                                            max_rows: 1,
                                            break_anywhere: true,
                                            overflow_character: Some('…'),
                                        };
                                        ui.label(job);
                                        if hit.open {
                                            tag(ui, theme, "open");
                                        }
                                    },
                                );
                                let label = hit.path.clone();
                                AgentControl::row(format!("composer.mention.row:{index}"), label)
                                    .selected(active)
                                    .attach(ui, &response);
                            }
                            Row::Command(entry) => {
                                let (icon_rect, _) = child.allocate_exact_size(
                                    egui::vec2(theme.sizes.icon_small, rect.height()),
                                    Sense::hover(),
                                );
                                row_icon(
                                    &child,
                                    theme,
                                    icon_rect,
                                    match entry.origin.group() {
                                        Group::Commands => icons::ACTION,
                                        Group::Skills => icons::SPECS,
                                    },
                                );
                                let (name_rect, _) = child.allocate_exact_size(
                                    egui::vec2(NAME_WIDTH, rect.height()),
                                    Sense::hover(),
                                );
                                child.painter().text(
                                    name_rect.left_center(),
                                    egui::Align2::LEFT_CENTER,
                                    format!("/{}", entry.name),
                                    egui::FontId::monospace(theme.text.mono),
                                    ink,
                                );
                                child.with_layout(
                                    egui::Layout::right_to_left(egui::Align::Center),
                                    |ui| {
                                        tag(ui, theme, entry.origin.tag());
                                        let mut job = LayoutJob::simple_singleline(
                                            entry.description.clone(),
                                            font_regular(theme.text.meta),
                                            c.text_muted,
                                        );
                                        job.wrap = egui::text::TextWrapping {
                                            max_width: ui.available_width().max(0.0),
                                            max_rows: 1,
                                            break_anywhere: true,
                                            overflow_character: Some('…'),
                                        };
                                        ui.with_layout(
                                            egui::Layout::left_to_right(egui::Align::Center),
                                            |ui| ui.label(job),
                                        );
                                    },
                                );
                                AgentControl::row(
                                    format!("composer.commands.row:{index}"),
                                    format!("/{} {}", entry.name, entry.description),
                                )
                                .selected(active)
                                .attach(ui, &response);
                            }
                        }
                        if response.clicked() {
                            shown.clicked = Some(index);
                        }
                    }
                    ui.add_space(theme.space.s4);
                    let top = ui.cursor().min;
                    ui.painter().hline(
                        top.x..=top.x + ui.available_width(),
                        top.y,
                        Stroke::new(1.0, c.border_strong),
                    );
                    ui.add_space(theme.space.s4);
                    ui.horizontal(|ui| {
                        ui.spacing_mut().item_spacing.x = 10.0;
                        ui.add_space(theme.space.s8);
                        key_cap(ui, theme, "↑↓", "move");
                        let verb = if opened.kind == Kind::At {
                            "insert"
                        } else {
                            "run or insert"
                        };
                        key_cap(ui, theme, "Enter", verb);
                        key_cap(ui, theme, "Esc", "close");
                    });
                });
        });
    shown
}
