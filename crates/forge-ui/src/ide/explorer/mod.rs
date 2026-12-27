//! Lazy Explorer tree: filesystem rows, gitignore dimming, polling and git badges.

pub mod badges;
mod drag;
mod ops;
pub mod tree;
pub mod watch;

use crate::icons;
use crate::kit::PopupSolid;
use std::collections::{BTreeMap, BTreeSet};
use std::ops::Range;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::mpsc::Receiver;
use std::time::Duration;

use egui::{Align2, CornerRadius, Pos2, Rect, RichText, ScrollArea, Sense, Stroke, Ui, vec2};

use badges::GitBadge;
pub use ops::FileRequest;
use ops::Ops;
use tree::{DEFAULT_DIR_CAP, DirListing, ExplorerEntry, relative_key};
use watch::{ExplorerCommand, ExplorerUpdate, ExplorerWorker};

use crate::drive::AgentControl;
use crate::ide::agent_id::path_hex;
use crate::ide::file_icons::{Entry, FileIcons};
use crate::ide::paint;
use crate::theme::{Theme, font_medium, font_regular};

const POLL_INTERVAL: Duration = Duration::from_millis(1000);

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ExplorerAction {
    OpenFile(PathBuf),
    OpenFolder,
    File(FileRequest),
}

#[derive(Clone, Debug, PartialEq, Eq)]
enum RowKind {
    Entry(ExplorerEntry),
    ShowMore { dir: PathBuf, hidden: usize },
}

#[derive(Clone, Debug)]
struct VisibleRow {
    kind: RowKind,
    depth: usize,
}

pub struct Explorer {
    root: Option<PathBuf>,
    worker: Option<ExplorerWorker>,
    updates: Option<Receiver<ExplorerUpdate>>,
    poll_interval: Duration,
    listings: BTreeMap<PathBuf, DirListing>,
    loading: BTreeSet<PathBuf>,
    expanded: BTreeSet<PathBuf>,
    show_more: BTreeSet<PathBuf>,
    badges: BTreeMap<String, GitBadge>,
    selected: Option<PathBuf>,
    watched_sent: BTreeSet<PathBuf>,
    row_rects: Vec<(PathBuf, Rect, bool)>,
    icons: Option<Arc<FileIcons>>,
    ops: Ops,
    drag: Option<drag::Drag>,
    list_rect: Option<Rect>,
    scroll_y: f32,
    scroll_pending: Option<f32>,
    scans_sent: usize,
}

impl Default for Explorer {
    fn default() -> Self {
        Self {
            root: None,
            worker: None,
            updates: None,
            poll_interval: POLL_INTERVAL,
            listings: BTreeMap::new(),
            loading: BTreeSet::new(),
            expanded: BTreeSet::new(),
            show_more: BTreeSet::new(),
            badges: BTreeMap::new(),
            selected: None,
            watched_sent: BTreeSet::new(),
            row_rects: Vec::new(),
            icons: None,
            ops: Ops::default(),
            drag: None,
            list_rect: None,
            scroll_y: 0.0,
            scroll_pending: None,
            scans_sent: 0,
        }
    }
}

impl Explorer {
    pub fn set_icons(&mut self, icons: Arc<FileIcons>) {
        self.icons = Some(icons);
    }

    fn folder_icons(&self) -> Option<&FileIcons> {
        self.icons.as_deref().filter(|icons| icons.has_folders())
    }

    pub fn with_poll_interval(mut self, interval: Duration) -> Self {
        self.poll_interval = interval;
        self
    }

    pub fn set_root(&mut self, root: &Path, repaint: Option<egui::Context>) {
        if self.root.as_deref() == Some(root) {
            return;
        }
        self.clear();
        self.root = Some(root.to_path_buf());
        let (worker, updates) = ExplorerWorker::start(self.poll_interval, repaint);
        worker.send(ExplorerCommand::SetRoot(root.to_path_buf()));
        self.worker = Some(worker);
        self.updates = Some(updates);
        self.loading.insert(root.to_path_buf());
    }

    fn clear(&mut self) {
        self.worker = None;
        self.updates = None;
        self.listings.clear();
        self.loading.clear();
        self.expanded.clear();
        self.show_more.clear();
        self.badges.clear();
        self.selected = None;
        self.watched_sent.clear();
        self.row_rects.clear();
        self.drag = None;
        self.list_rect = None;
        self.scroll_y = 0.0;
        self.scroll_pending = Some(0.0);
    }

    pub fn load_sample(&mut self) {
        self.clear();
        let root = PathBuf::from("sample-project");
        self.root = Some(root.clone());
        let entry = |rel: &str, is_dir: bool, badge: Option<GitBadge>| ExplorerEntry {
            path: root.join(rel),
            name: Path::new(rel)
                .file_name()
                .map(|n| n.to_string_lossy().into_owned())
                .unwrap_or_else(|| rel.to_owned()),
            is_dir,
            ignored: false,
            badge,
        };
        let src = entry("src", true, None);
        let app = entry("src/app", true, None);
        let blog = entry("src/app/blog", true, None);
        let lib = entry("src/lib", true, None);
        let ui = entry("src/ui", true, None);
        let public = entry("public", true, None);
        let tests = entry("tests", true, None);
        self.listings.insert(
            root.clone(),
            DirListing {
                entries: vec![
                    src.clone(),
                    public,
                    tests,
                    entry("package.json", false, None),
                    entry("README.md", false, None),
                ],
                total_entries: 5,
                error: None,
            },
        );
        self.listings.insert(
            src.path.clone(),
            DirListing {
                entries: vec![app.clone(), lib.clone(), ui.clone()],
                total_entries: 3,
                error: None,
            },
        );
        self.listings.insert(
            app.path.clone(),
            DirListing {
                entries: vec![blog.clone()],
                total_entries: 1,
                error: None,
            },
        );
        self.listings.insert(
            blog.path.clone(),
            DirListing {
                entries: vec![
                    entry("src/app/blog/page.tsx", false, Some(GitBadge::Modified)),
                    entry("src/app/blog/layout.tsx", false, None),
                ],
                total_entries: 2,
                error: None,
            },
        );
        self.listings.insert(
            lib.path.clone(),
            DirListing {
                entries: vec![entry("src/lib/posts.ts", false, Some(GitBadge::Modified))],
                total_entries: 1,
                error: None,
            },
        );
        self.listings.insert(
            ui.path.clone(),
            DirListing {
                entries: vec![
                    entry("src/ui/Pager.tsx", false, Some(GitBadge::Added)),
                    entry("src/ui/Header.tsx", false, None),
                ],
                total_entries: 2,
                error: None,
            },
        );
        for dir in [src.path, app.path, blog.path, lib.path, ui.path] {
            self.expanded.insert(dir);
        }
        let page = root.join("src/app/blog/page.tsx");
        self.selected = Some(page);
        self.badges
            .insert("src/app/blog/page.tsx".into(), GitBadge::Modified);
        self.badges
            .insert("src/lib/posts.ts".into(), GitBadge::Modified);
        self.badges
            .insert("src/ui/Pager.tsx".into(), GitBadge::Added);
    }

    /// Replace git badges from the daemon repo status. The Explorer still owns directory
    /// polling; repository state has one owner in the source-control port path.
    pub fn set_git_badges(&mut self, badges: BTreeMap<String, GitBadge>) {
        if self.badges == badges {
            return;
        }
        self.badges = badges;
        let root = self.root.clone();
        let all_badges = self.badges.clone();
        if let Some(root) = root {
            for listing in self.listings.values_mut() {
                for entry in &mut listing.entries {
                    entry.badge = relative_key(&root, &entry.path)
                        .and_then(|key| all_badges.get(&key).copied());
                }
            }
        }
    }

    pub fn selected_file(&self) -> Option<&Path> {
        self.selected.as_deref()
    }

    pub fn select(&mut self, path: PathBuf) {
        self.selected = Some(path);
    }

    pub fn known_files(&self) -> Vec<(PathBuf, Option<GitBadge>)> {
        self.listings
            .values()
            .flat_map(|listing| listing.entries.iter())
            .filter(|entry| !entry.is_dir && !entry.ignored)
            .map(|entry| (entry.path.clone(), entry.badge))
            .collect()
    }

    pub fn open_dirs(&self) -> BTreeSet<PathBuf> {
        let Some(root) = &self.root else {
            return BTreeSet::new();
        };
        self.expanded
            .iter()
            .filter_map(|dir| dir.strip_prefix(root).ok().map(Path::to_path_buf))
            .filter(|relative| !relative.as_os_str().is_empty())
            .collect()
    }

    /// Open the folders of a parked snapshot and read them. Folders that are gone list as
    /// empty and the row stays closed to the eye.
    pub fn restore_open_dirs(&mut self, dirs: &BTreeSet<PathBuf>) {
        let Some(root) = self.root.clone() else {
            return;
        };
        for relative in dirs {
            let dir = root.join(relative);
            if self.expanded.insert(dir.clone()) && !self.listings.contains_key(&dir) {
                self.request_scan(&dir);
            }
        }
        self.send_watch_list();
    }

    pub fn root(&self) -> Option<&Path> {
        self.root.as_deref()
    }

    pub fn scroll_offset(&self) -> f32 {
        self.scroll_pending.unwrap_or(self.scroll_y)
    }

    pub fn restore_scroll(&mut self, offset: f32) {
        self.scroll_pending = Some(offset.max(0.0));
    }

    pub fn drag_target(&self) -> Option<&Path> {
        self.drag.as_ref().and_then(|drag| drag.target.as_deref())
    }

    pub fn list_rect(&self) -> Option<Rect> {
        self.list_rect
    }

    fn scroll_ready(&self) -> bool {
        self.loading.is_empty()
            && self
                .root
                .as_deref()
                .is_some_and(|root| self.listings.contains_key(root))
    }

    fn drain_updates(&mut self) {
        let Some(rx) = &self.updates else {
            return;
        };
        let mut updates = Vec::new();
        while let Ok(update) = rx.try_recv() {
            updates.push(update);
        }
        for update in updates {
            match update {
                ExplorerUpdate::Dir {
                    dir, mut listing, ..
                } => {
                    self.loading.remove(&dir);
                    self.apply_badges(&mut listing);
                    self.listings.insert(dir, listing);
                }
                ExplorerUpdate::GitStatus { badges } => {
                    self.badges = badges;
                    let root = self.root.clone();
                    let all_badges = self.badges.clone();
                    if let Some(root) = root {
                        for listing in self.listings.values_mut() {
                            for entry in &mut listing.entries {
                                entry.badge = relative_key(&root, &entry.path)
                                    .and_then(|key| all_badges.get(&key).copied());
                            }
                        }
                    }
                }
            }
        }
    }

    fn apply_badges(&self, listing: &mut DirListing) {
        let Some(root) = &self.root else {
            return;
        };
        for entry in &mut listing.entries {
            entry.badge =
                relative_key(root, &entry.path).and_then(|key| self.badges.get(&key).copied());
        }
    }

    fn request_scan(&mut self, dir: &Path) {
        let cap = if self.show_more.contains(dir) {
            usize::MAX
        } else {
            DEFAULT_DIR_CAP
        };
        if self.loading.insert(dir.to_path_buf())
            && let Some(worker) = &self.worker
        {
            self.scans_sent += 1;
            worker.send(ExplorerCommand::Scan {
                dir: dir.to_path_buf(),
                cap,
            });
        }
    }

    pub fn scans_sent(&self) -> usize {
        self.scans_sent
    }

    pub fn is_loading(&self) -> bool {
        !self.loading.is_empty()
    }

    pub fn refresh_now(&mut self) {
        self.refresh();
    }

    fn refresh(&mut self) {
        let dirs: Vec<PathBuf> = self
            .root
            .iter()
            .chain(self.expanded.iter())
            .cloned()
            .collect();
        for dir in dirs {
            self.loading.remove(&dir);
            self.request_scan(&dir);
        }
    }

    fn send_watch_list(&mut self) {
        let mut watched = BTreeSet::new();
        if let Some(root) = &self.root {
            watched.insert(root.clone());
        }
        watched.extend(self.expanded.iter().cloned());
        if watched != self.watched_sent {
            self.watched_sent = watched.clone();
            if let Some(worker) = &self.worker {
                worker.send(ExplorerCommand::Watch(watched));
            }
        }
    }

    fn row_count(&self) -> usize {
        self.root.as_deref().map_or(0, |root| self.count_rows(root))
    }

    fn count_rows(&self, dir: &Path) -> usize {
        let Some(listing) = self.listings.get(dir) else {
            return 0;
        };
        let mut count = 0;
        for entry in &listing.entries {
            count += 1;
            if entry.is_dir && self.expanded.contains(&entry.path) {
                count += self.count_rows(&entry.path);
            }
        }
        count + usize::from(listing.total_entries > listing.entries.len())
    }

    fn rows_in(&self, range: Range<usize>) -> Vec<VisibleRow> {
        let mut out = Vec::with_capacity(range.len());
        if let Some(root) = &self.root {
            let mut index = 0;
            self.append_rows(root, 0, &mut index, &range, &mut out);
        }
        out
    }

    fn append_rows(
        &self,
        dir: &Path,
        depth: usize,
        index: &mut usize,
        range: &Range<usize>,
        out: &mut Vec<VisibleRow>,
    ) {
        let Some(listing) = self.listings.get(dir) else {
            return;
        };
        for entry in &listing.entries {
            if *index >= range.end {
                return;
            }
            if range.contains(index) {
                out.push(VisibleRow {
                    kind: RowKind::Entry(entry.clone()),
                    depth,
                });
            }
            *index += 1;
            if entry.is_dir && self.expanded.contains(&entry.path) {
                self.append_rows(&entry.path, depth + 1, index, range, out);
            }
        }
        let hidden = listing.total_entries.saturating_sub(listing.entries.len());
        if hidden > 0 && range.contains(index) {
            out.push(VisibleRow {
                kind: RowKind::ShowMore {
                    dir: dir.to_path_buf(),
                    hidden,
                },
                depth,
            });
        }
        if hidden > 0 {
            *index += 1;
        }
    }

    fn rollup_badge(&self, entry: &ExplorerEntry) -> Option<GitBadge> {
        if let Some(badge) = entry.badge {
            return Some(badge);
        }
        if !entry.is_dir {
            return None;
        }
        let root = self.root.as_ref()?;
        let prefix = relative_key(root, &entry.path)?;
        let prefix = format!("{prefix}/");
        self.badges
            .iter()
            .find_map(|(path, badge)| path.starts_with(&prefix).then_some(*badge))
    }

    pub fn show(&mut self, ui: &mut Ui, theme: &Theme) -> Option<ExplorerAction> {
        self.drain_updates();
        self.send_watch_list();
        self.row_rects.clear();
        self.handle_keys(ui);
        let c = theme.colors;
        ui.add_space(theme.space.s8);
        ui.horizontal(|ui| {
            ui.add_space(theme.space.s8);
            ui.label(
                RichText::new("Explorer")
                    .font(font_medium(theme.text.dense))
                    .color(c.text),
            );
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                ui.add_space(theme.space.s8);
                let (refresh_rect, refresh) = ui.allocate_exact_size(
                    vec2(theme.sizes.icon_inline, theme.sizes.icon_inline),
                    Sense::click(),
                );
                AgentControl::button("explorer.refresh", "Refresh").attach(ui, &refresh);
                let color = if refresh.hovered() {
                    c.text
                } else {
                    c.text_muted
                };
                icons::REFRESH.paint(ui, refresh_rect, color);
                if refresh.clicked() {
                    self.refresh();
                }
                ui.add_space(theme.space.s4);
                let (plus_rect, plus) = ui.allocate_exact_size(
                    vec2(theme.sizes.icon_inline, theme.sizes.icon_inline),
                    Sense::click(),
                );
                let color = if plus.hovered() { c.text } else { c.text_muted };
                icons::PLUS.paint(ui, plus_rect, color);
                AgentControl::button("explorer.new_file", "New file").attach(ui, &plus);
                self.header_new_file(&plus);
            });
        });
        ui.add_space(theme.space.s4);
        let mut action = self.show_ops_bar(ui, theme);

        let Some(root) = self.root.clone() else {
            return self.empty_no_project(ui, theme).or(action);
        };
        if self.loading.contains(&root) && !self.listings.contains_key(&root) {
            ui.add_space(theme.space.s16);
            ui.label(
                RichText::new("Loading…")
                    .font(font_regular(theme.text.small))
                    .color(c.text_muted),
            );
            return action;
        }
        if let Some(listing) = self.listings.get(&root)
            && let Some(error) = &listing.error
        {
            ui.add_space(theme.space.s16);
            ui.label(
                RichText::new("Cannot read this folder")
                    .font(font_regular(theme.text.small))
                    .color(c.error),
            );
            ui.label(
                RichText::new(error)
                    .font(font_regular(theme.text.micro))
                    .color(c.text_muted),
            );
            return action;
        }
        if self.listings.get(&root).is_some_and(DirListing::is_empty) {
            ui.add_space(theme.space.s16);
            ui.label(
                RichText::new("Empty")
                    .font(font_regular(theme.text.small))
                    .color(c.text_muted),
            );
            return action;
        }

        let total = self.row_count();
        let row_height = (theme.text.small * theme.text.line + theme.space.s6).round();
        let mut area = ScrollArea::vertical().auto_shrink([false, false]);
        if let Some(offset) = self.scroll_pending
            && (offset == 0.0 || self.scroll_ready())
        {
            self.scroll_pending = None;
            area = area.vertical_scroll_offset(offset);
        } else if self.scroll_pending.is_none()
            && let Some(delta) = self.drag_wants_scroll(ui)
        {
            area = area.vertical_scroll_offset((self.scroll_y + delta).max(0.0));
        }
        let shown = area.show_rows(ui, row_height, total, |ui, range| {
            for row in self.rows_in(range) {
                if let Some(found) = self.row(ui, theme, row, row_height) {
                    action = Some(found);
                }
            }
        });
        if self.scroll_pending.is_none() {
            self.scroll_y = shown.state.clamped_offset().y;
        }
        self.list_rect = Some(shown.inner_rect);
        if self.drag_active()
            && self
                .root
                .as_deref()
                .is_some_and(|root| self.is_drop_target(root))
        {
            ui.painter().rect_stroke(
                shown.inner_rect.shrink(1.0),
                CornerRadius::ZERO,
                Stroke::new(1.0, c.border_strong),
                egui::StrokeKind::Inside,
            );
        }
        action.or_else(|| self.drive_drag(ui, theme))
    }

    fn empty_no_project(&mut self, ui: &mut Ui, theme: &Theme) -> Option<ExplorerAction> {
        let c = theme.colors;
        ui.add_space(ui.available_height() / 3.0);
        let mut action = None;
        ui.vertical_centered(|ui| {
            ui.label(
                RichText::new("Open a folder")
                    .font(font_medium(theme.text.dense))
                    .color(c.text_muted),
            );
            ui.add_space(theme.space.s6);
            let button = egui::Button::new(
                RichText::new("Open folder…")
                    .font(font_regular(theme.text.small))
                    .color(c.text),
            )
            .fill(c.surface_2)
            .stroke(Stroke::new(1.0, c.border_strong))
            .corner_radius(CornerRadius::same(theme.radii.r8));
            let response = ui.add(button);
            AgentControl::button("explorer.open_folder", "Open folder…").attach(ui, &response);
            if response.clicked() {
                action = Some(ExplorerAction::OpenFolder);
            }
        });
        action
    }

    fn row(
        &mut self,
        ui: &mut Ui,
        theme: &Theme,
        row: VisibleRow,
        row_height: f32,
    ) -> Option<ExplorerAction> {
        let c = theme.colors;
        let width = ui.available_width().max(1.0);
        let (rect, response) =
            ui.allocate_exact_size(vec2(width, row_height), Sense::click_and_drag());
        if response.hovered() {
            ui.painter()
                .rect_filled(rect, CornerRadius::same(theme.radii.r8), c.hover);
        }
        match row.kind {
            RowKind::ShowMore { dir, hidden } => {
                AgentControl::row(
                    format!("explorer.more:{}", path_hex(&dir, self.root.as_deref())),
                    format!("Show more ({hidden} hidden)"),
                )
                .attach(ui, &response);
                let mut x = rect.left() + theme.space.s8 + row.depth as f32 * theme.space.s14;
                if self.folder_icons().is_some() {
                    x += theme.space.s10 + theme.sizes.icon_inline + theme.space.s6;
                }
                ui.painter().text(
                    Pos2::new(x, rect.center().y),
                    Align2::LEFT_CENTER,
                    format!("Show more ({hidden} hidden)"),
                    font_regular(theme.text.small),
                    c.text_muted,
                );
                if response.clicked() {
                    self.show_more.insert(dir.clone());
                    self.loading.remove(&dir);
                    self.request_scan(&dir);
                }
                None
            }
            RowKind::Entry(entry) => {
                let selected = self.selected.as_ref() == Some(&entry.path);
                let hex = path_hex(&entry.path, self.root.as_deref());
                let shown =
                    relative_key(self.root.as_deref().unwrap_or(Path::new("")), &entry.path)
                        .unwrap_or_else(|| entry.name.clone());
                let control = if entry.is_dir {
                    AgentControl::row(format!("explorer.toggle:{hex}"), shown)
                } else {
                    AgentControl::row(format!("explorer.row:{hex}"), shown)
                };
                control.selected(selected).attach(ui, &response);
                if selected {
                    ui.painter()
                        .rect_filled(rect, CornerRadius::same(theme.radii.r8), c.selected);
                }
                if self.is_drop_target(&entry.path) {
                    ui.painter().rect(
                        rect,
                        CornerRadius::same(theme.radii.r8),
                        c.selected,
                        Stroke::new(1.0, c.border_strong),
                        egui::StrokeKind::Inside,
                    );
                }
                let indent = theme.space.s8 + row.depth as f32 * theme.space.s14;
                let expanded = entry.is_dir && self.expanded.contains(&entry.path);
                if entry.is_dir {
                    paint::expansion_triangle(
                        ui,
                        Pos2::new(
                            rect.left() + indent + theme.sizes.tree_expander / 2.0,
                            rect.center().y,
                        ),
                        expanded,
                        theme.sizes.tree_expander,
                        c.text_muted,
                    );
                }
                // With folder icons, files leave the arrow's room free so icons line up.
                let icons = if entry.is_dir {
                    self.folder_icons()
                } else {
                    self.icons.as_deref().filter(|icons| icons.is_active())
                };
                let mut x = rect.left() + indent;
                if entry.is_dir || self.folder_icons().is_some() {
                    x += theme.space.s10;
                }
                let label_x = match icons {
                    Some(icons) => {
                        let size = theme.sizes.icon_inline;
                        if ui.is_rect_visible(rect) {
                            let what = if entry.is_dir {
                                Entry::Folder { open: expanded }
                            } else {
                                Entry::File(&entry.name)
                            };
                            let at = Pos2::new(x, rect.center().y);
                            icons.paint(ui.painter(), theme, what, at, size, entry.ignored);
                        }
                        x + size + theme.space.s6
                    }
                    None => x,
                };
                let color = if entry.ignored {
                    c.text_disabled
                } else if selected {
                    c.text_strong
                } else {
                    c.text_2
                };
                self.paint_row_fill(ui, rect, theme, &entry.path);
                let mut field_action = None;
                if self.renaming(&entry.path) {
                    field_action = self.rename_field(ui, theme, rect, label_x);
                } else {
                    ui.painter().text(
                        Pos2::new(label_x, rect.center().y),
                        Align2::LEFT_CENTER,
                        &entry.name,
                        font_regular(theme.text.small),
                        color,
                    );
                }
                if let Some(badge) = self.rollup_badge(&entry) {
                    let badge_color = match badge {
                        GitBadge::Modified => c.warn,
                        GitBadge::Added => c.ok,
                        GitBadge::Deleted => c.error,
                        GitBadge::Unmerged => c.review,
                        GitBadge::Untracked | GitBadge::Renamed | GitBadge::Copied => c.text_muted,
                    };
                    if entry.is_dir {
                        ui.painter().circle_filled(
                            Pos2::new(rect.right() - theme.space.s12, rect.center().y),
                            theme.sizes.chip_dot_small / 2.0,
                            badge_color,
                        );
                    } else {
                        ui.painter().text(
                            Pos2::new(rect.right() - theme.space.s8, rect.center().y),
                            Align2::RIGHT_CENTER,
                            badge.label(),
                            font_regular(theme.text.chip_small),
                            badge_color,
                        );
                    }
                }
                self.row_rects
                    .push((entry.path.clone(), rect, entry.is_dir));
                if response.clicked() || response.secondary_clicked() {
                    self.ops.target = Some((entry.path.clone(), entry.is_dir));
                    self.ops.active = true;
                }
                if response.drag_started_by(egui::PointerButton::Primary) {
                    self.start_drag(entry.path.clone(), entry.is_dir);
                }
                let mut chosen = None;
                egui::Popup::context_menu(&response)
                    .close_behavior(egui::PopupCloseBehavior::CloseOnClickOutside)
                    .frame(crate::sessions::popup_frame(theme))
                    .style(crate::sessions::menu_rows(theme))
                    .width(190.0)
                    .show_solid(&response.ctx, |ui| {
                        chosen = self.menu_contents(ui, theme, &entry.path)
                    });
                if let Some(choice) = chosen {
                    self.apply_choice(ui.ctx(), entry.path.clone(), entry.is_dir, choice);
                }
                if field_action.is_some() {
                    return field_action;
                }
                if response.clicked() && !self.is_editing_name() {
                    if entry.is_dir {
                        if !self.expanded.insert(entry.path.clone()) {
                            self.expanded.remove(&entry.path);
                        } else if !self.listings.contains_key(&entry.path) {
                            self.request_scan(&entry.path);
                        }
                        self.send_watch_list();
                    } else {
                        self.selected = Some(entry.path.clone());
                        return Some(ExplorerAction::OpenFile(entry.path));
                    }
                }
                None
            }
        }
    }
}
