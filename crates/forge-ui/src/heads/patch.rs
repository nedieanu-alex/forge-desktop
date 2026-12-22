use forge_core::hydra::HeadDiffFile;

use crate::ide::agent_id::fnv_u64;
use crate::ide::diff_tab::LineKind;

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum PatchRow {
    Fold(u32),
    Line {
        kind: LineKind,
        old: Option<u32>,
        new: Option<u32>,
        text: String,
    },
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FileSection {
    pub path: String,
    pub added: u32,
    pub removed: u32,
    pub note: Option<&'static str>,
    pub rows: Vec<PatchRow>,
    pub folds: Vec<usize>,
    pub longest: usize,
    pub hash: u64,
}

pub const NEW_FILE: &str = "new file";
pub const DELETED: &str = "deleted";
pub const RENAMED: &str = "renamed";
pub const BINARY: &str = "binary";
pub const NOT_IN_PATCH: &str = "not in this diff";

fn hunk_starts(header: &str) -> Option<(u32, u32)> {
    let mut parts = header.strip_prefix("@@ ")?.split(' ');
    let mut number = |sign: char| -> Option<u32> {
        parts
            .next()?
            .strip_prefix(sign)?
            .split(',')
            .next()?
            .parse()
            .ok()
    };
    Some((number('-')?, number('+')?))
}

fn section(index: usize, chunk: &str, files: &[HeadDiffFile]) -> FileSection {
    let mut path = None;
    let mut note = None;
    let mut rows = Vec::new();
    let mut folds = Vec::new();
    let mut longest = 0;
    let (mut old, mut new) = (1, 1);
    let mut in_hunk = false;
    let (mut added, mut removed) = (0, 0);
    for raw in chunk.lines().skip(1) {
        if let Some((old_at, new_at)) = hunk_starts(raw) {
            in_hunk = true;
            let (old_at, new_at) = (old_at.max(1), new_at.max(1));
            let skipped = new_at.saturating_sub(new);
            if skipped > 0 {
                folds.push(rows.len());
                rows.push(PatchRow::Fold(skipped));
            }
            (old, new) = (old_at, new_at);
            continue;
        }
        if !in_hunk {
            if let Some(name) = raw.strip_prefix("+++ b/") {
                path = Some(name.to_owned());
            } else if let Some(name) = raw.strip_prefix("--- a/") {
                path.get_or_insert_with(|| name.to_owned());
            } else if let Some(name) = raw.strip_prefix("rename to ") {
                path = Some(name.to_owned());
                note = Some(RENAMED);
            } else if raw.starts_with("new file mode") {
                note = Some(NEW_FILE);
            } else if raw.starts_with("deleted file mode") {
                note = Some(DELETED);
            } else if raw.starts_with("Binary files ") || raw == "GIT binary patch" {
                note = Some(BINARY);
            }
            continue;
        }
        let mut chars = raw.chars();
        let sign = chars.next();
        let text = chars.as_str().replace('\t', "    ");
        let (kind, old_no, new_no) = match sign {
            Some('+') => (LineKind::Add, None, Some(new)),
            Some('-') => (LineKind::Del, Some(old), None),
            Some('\\') => (LineKind::Meta, None, None),
            _ => (LineKind::Context, Some(old), Some(new)),
        };
        old += u32::from(old_no.is_some());
        new += u32::from(new_no.is_some());
        added += u32::from(kind == LineKind::Add);
        removed += u32::from(kind == LineKind::Del);
        longest = longest.max(text.chars().count());
        rows.push(PatchRow::Line {
            kind,
            old: old_no,
            new: new_no,
            text,
        });
    }
    let listed = files.get(index);
    FileSection {
        path: listed
            .map(|file| file.path.clone())
            .or(path)
            .unwrap_or_default(),
        added: listed.map_or(added, |file| file.added),
        removed: listed.map_or(removed, |file| file.removed),
        note,
        rows,
        folds,
        longest,
        hash: fnv_u64(chunk.as_bytes()),
    }
}

pub fn sections(patch: &str, files: &[HeadDiffFile]) -> Vec<FileSection> {
    let mut starts = Vec::new();
    let mut at = 0;
    for line in patch.split_inclusive('\n') {
        if line.starts_with("diff --git ") {
            starts.push(at);
        }
        at += line.len();
    }
    let mut out: Vec<FileSection> = starts
        .iter()
        .enumerate()
        .map(|(index, start)| {
            let end = starts.get(index + 1).copied().unwrap_or(patch.len());
            section(index, &patch[*start..end], files)
        })
        .collect();
    for file in files.iter().skip(out.len()) {
        out.push(FileSection {
            path: file.path.clone(),
            added: file.added,
            removed: file.removed,
            note: Some(NOT_IN_PATCH),
            rows: Vec::new(),
            folds: Vec::new(),
            longest: 0,
            hash: 0,
        });
    }
    out
}

impl FileSection {
    pub fn y_of(&self, index: usize, line_h: f32, fold_h: f32) -> f32 {
        let folds = self.folds.partition_point(|fold| *fold < index);
        index as f32 * line_h + folds as f32 * (fold_h - line_h)
    }

    pub fn first_visible(&self, top: f32, line_h: f32, fold_h: f32) -> usize {
        let (mut low, mut high) = (0, self.rows.len());
        while low < high {
            let mid = (low + high) / 2;
            if self.y_of(mid + 1, line_h, fold_h) < top {
                low = mid + 1;
            } else {
                high = mid;
            }
        }
        low
    }
}
