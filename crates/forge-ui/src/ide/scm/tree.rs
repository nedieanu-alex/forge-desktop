use std::collections::HashSet;

use forge_core::ipc_repo::{DiffSide, StatusEntry};

use super::ScmGroups;

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum TreeRow {
    Title {
        text: String,
    },
    Folder {
        dir: String,
        open: bool,
        side: DiffSide,
    },
    File {
        entry: StatusEntry,
        side: DiffSide,
        indent: bool,
    },
}

pub type Collapsed = HashSet<(DiffSide, String)>;

fn dir_of(path: &str) -> &str {
    path.rfind('/').map_or("", |at| &path[..at])
}

fn group_rows(
    rows: &mut Vec<TreeRow>,
    title: &str,
    entries: &[StatusEntry],
    side: DiffSide,
    collapsed: &Collapsed,
) {
    if entries.is_empty() {
        return;
    }
    rows.push(TreeRow::Title {
        text: format!("{title} · {}", entries.len()),
    });
    let mut sorted: Vec<&StatusEntry> = entries.iter().collect();
    sorted.sort_by(|a, b| (dir_of(&a.path), &a.path).cmp(&(dir_of(&b.path), &b.path)));
    let mut current: Option<&str> = None;
    for entry in sorted {
        let dir = dir_of(&entry.path);
        if current != Some(dir) {
            current = Some(dir);
            if !dir.is_empty() {
                rows.push(TreeRow::Folder {
                    dir: dir.to_owned(),
                    open: !collapsed.contains(&(side, dir.to_owned())),
                    side,
                });
            }
        }
        if !dir.is_empty() && collapsed.contains(&(side, dir.to_owned())) {
            continue;
        }
        rows.push(TreeRow::File {
            entry: entry.clone(),
            side,
            indent: !dir.is_empty(),
        });
    }
}

pub fn build_rows(groups: &ScmGroups, collapsed: &Collapsed) -> Vec<TreeRow> {
    let mut rows = Vec::new();
    group_rows(
        &mut rows,
        "Staged",
        &groups.staged,
        DiffSide::Staged,
        collapsed,
    );
    group_rows(
        &mut rows,
        "Changes",
        &groups.changes,
        DiffSide::Unstaged,
        collapsed,
    );
    group_rows(
        &mut rows,
        "Untracked",
        &groups.untracked,
        DiffSide::Unstaged,
        collapsed,
    );
    group_rows(
        &mut rows,
        "Conflicts",
        &groups.conflicts,
        DiffSide::Unstaged,
        collapsed,
    );
    rows
}
