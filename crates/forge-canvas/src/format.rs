use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

use forge_core::UnixMs;
use forge_core::ipc_artifacts::{ArtifactKind, BoardId, CanvasId, EditBy};
use forge_paths::project::ProjectDirs;
use serde::{Deserialize, Serialize};

use crate::ids::{CanvasPaths, canvas_id_from_title};
use crate::{
    BOARD_MAX_BYTES, BOARDS_MAX, COMMENTS_MAX, CanvasError, INDEX_MAX_BYTES, WIDTH_MAX, WIDTH_MIN,
};

pub const FORMAT_VERSION: u32 = 1;
pub const INDEX_FILE: &str = "canvas.json";
pub const BOARDS_DIR: &str = "boards";
pub const TRASH_DIR: &str = ".trash";
pub const UNDO_DIR: &str = ".undo";
pub const TITLE_MAX_CHARS: usize = 80;
pub const COMMENT_MAX_CHARS: usize = 2_000;
pub const FIRST_BOARD_TITLE: &str = "Desktop";
pub const FIRST_BOARD_WIDTH: u16 = 1440;
pub const NEW_BOARD: &str = "<main data-fid=\"n1\">\n</main>\n";
pub const TRASH_KEEP: usize = 50;
pub const TRASH_MAX_BYTES: u64 = 16 * 1024 * 1024;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Index {
    pub format: u32,
    pub title: String,
    pub kind: ArtifactKind,
    pub boards: Vec<IndexBoard>,
    #[serde(default)]
    pub comments: Vec<IndexComment>,
    #[serde(default)]
    pub next_comment: u32,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct IndexBoard {
    pub id: BoardId,
    pub title: String,
    pub file: String,
    pub width: u16,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub height: Option<u16>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct IndexComment {
    pub id: u32,
    pub board: BoardId,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub node: Option<String>,
    pub text: String,
    pub by: EditBy,
    pub at_ms: UnixMs,
    pub resolved: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TrashNote {
    pub board: IndexBoard,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub after: Option<BoardId>,
}

fn io(path: &Path, source: std::io::Error) -> CanvasError {
    CanvasError::Io {
        path: path.to_path_buf(),
        source,
    }
}

fn invalid(field: &str, why: impl Into<String>) -> CanvasError {
    CanvasError::Invalid {
        field: field.to_owned(),
        why: why.into(),
    }
}

pub fn read_capped(path: &Path, max: u64, what: &str) -> Result<String, CanvasError> {
    let meta = std::fs::metadata(path).map_err(|err| io(path, err))?;
    if meta.len() > max {
        return Err(CanvasError::TooLarge {
            what: format!("{what} is {} KiB", meta.len().div_ceil(1024)),
            max,
        });
    }
    std::fs::read_to_string(path).map_err(|err| io(path, err))
}

pub fn write_atomic(path: &Path, bytes: &[u8]) -> Result<(), CanvasError> {
    static NEXT: AtomicU64 = AtomicU64::new(0);
    let Some(dir) = path.parent() else {
        return Err(invalid("path", "a file needs a folder"));
    };
    let name = path
        .file_name()
        .map(|name| name.to_string_lossy().into_owned())
        .unwrap_or_default();
    let temp = dir.join(format!(
        ".{name}.{}-{}.tmp",
        std::process::id(),
        NEXT.fetch_add(1, Ordering::Relaxed)
    ));
    let written = std::fs::write(&temp, bytes).and_then(|()| std::fs::rename(&temp, path));
    if let Err(err) = written {
        let _ = std::fs::remove_file(&temp);
        return Err(io(path, err));
    }
    Ok(())
}

fn check_title(title: &str) -> Result<&str, CanvasError> {
    let title = title.trim();
    if title.is_empty() || title.chars().count() > TITLE_MAX_CHARS {
        return Err(invalid(
            "title",
            format!("1 to {TITLE_MAX_CHARS} characters"),
        ));
    }
    if title.chars().any(char::is_control) {
        return Err(invalid("title", "no control characters"));
    }
    Ok(title)
}

pub fn load_index(paths: &CanvasPaths) -> Result<Index, CanvasError> {
    let path = paths.resolve(INDEX_FILE)?;
    let text = read_capped(&path, INDEX_MAX_BYTES, "canvas.json")?;
    let index: Index = serde_json::from_str(&text).map_err(|err| CanvasError::BadHtml {
        line: u32::try_from(err.line()).unwrap_or(0),
        why: format!("canvas.json: {err}"),
    })?;
    if index.format != FORMAT_VERSION {
        return Err(invalid(
            "format",
            format!(
                "canvas.json format {} is not {FORMAT_VERSION}",
                index.format
            ),
        ));
    }
    if index.boards.len() > BOARDS_MAX {
        return Err(CanvasError::TooLarge {
            what: "canvas.json lists too many boards".to_owned(),
            max: BOARDS_MAX as u64,
        });
    }
    let mut ids: Vec<&BoardId> = index.boards.iter().map(|b| &b.id).collect();
    ids.sort_unstable();
    ids.dedup();
    if ids.len() != index.boards.len() {
        return Err(invalid("boards", "canvas.json lists a board twice"));
    }
    Ok(index)
}

pub fn save_index_atomic(paths: &CanvasPaths, index: &Index) -> Result<(), CanvasError> {
    let path = paths.resolve(INDEX_FILE)?;
    let text = index_text(index)?;
    if text.len() as u64 > INDEX_MAX_BYTES {
        return Err(CanvasError::TooLarge {
            what: "canvas.json".to_owned(),
            max: INDEX_MAX_BYTES,
        });
    }
    write_atomic(&path, text.as_bytes())
}

pub fn index_text(index: &Index) -> Result<String, CanvasError> {
    serde_json::to_string_pretty(index)
        .map(|mut text| {
            text.push('\n');
            text
        })
        .map_err(|err| invalid("canvas.json", err.to_string()))
}

fn ensure_dir(paths: &CanvasPaths, rel: &str) -> Result<PathBuf, CanvasError> {
    let dir = paths.resolve(rel)?;
    std::fs::create_dir_all(&dir).map_err(|err| io(&dir, err))?;
    Ok(paths.resolve(rel)?)
}

pub fn new_canvas(dirs: &ProjectDirs, title: &str) -> Result<(CanvasId, Index), CanvasError> {
    new_canvas_with(dirs, title, FIRST_BOARD_TITLE, FIRST_BOARD_WIDTH)
}

pub fn new_canvas_with(
    dirs: &ProjectDirs,
    title: &str,
    board: &str,
    width: u16,
) -> Result<(CanvasId, Index), CanvasError> {
    let title = check_title(title)?;
    let canvases = dirs.canvases();
    std::fs::create_dir_all(&canvases).map_err(|err| io(&canvases, err))?;
    let id = canvas_id_from_title(title, |id| canvases.join(id).exists())?;
    let paths = CanvasPaths::at(dirs, &id);
    std::fs::create_dir(paths.root()).map_err(|err| io(paths.root(), err))?;
    paths.resolve(INDEX_FILE)?;
    let mut index = Index {
        format: FORMAT_VERSION,
        title: title.to_owned(),
        kind: ArtifactKind::Design,
        boards: Vec::new(),
        comments: Vec::new(),
        next_comment: 1,
    };
    add_board(&paths, &mut index, board, width, None)?;
    save_index_atomic(&paths, &index)?;
    Ok((id, index))
}

pub fn board_ids(index: &Index) -> Vec<String> {
    index.boards.iter().map(|b| b.id.to_string()).collect()
}

pub fn board_position(index: &Index, board: &BoardId) -> Result<usize, CanvasError> {
    index
        .boards
        .iter()
        .position(|b| b.id == *board)
        .ok_or_else(|| CanvasError::NotFound {
            what: format!("board {board}"),
            valid: board_ids(index),
        })
}

pub fn add_board(
    paths: &CanvasPaths,
    index: &mut Index,
    title: &str,
    width: u16,
    after: Option<&BoardId>,
) -> Result<BoardId, CanvasError> {
    let title = check_title(title)?;
    if !(WIDTH_MIN..=WIDTH_MAX).contains(&width) {
        return Err(invalid(
            "width",
            format!("{WIDTH_MIN} to {WIDTH_MAX} (1440 desktop, 390 phone)"),
        ));
    }
    if index.boards.len() >= BOARDS_MAX {
        return Err(CanvasError::TooLarge {
            what: "a canvas with more boards".to_owned(),
            max: BOARDS_MAX as u64,
        });
    }
    let at = match after {
        Some(after) => board_position(index, after)? + 1,
        None => index.boards.len(),
    };
    let boards_dir = ensure_dir(paths, BOARDS_DIR)?;
    let taken = |id: &str| {
        index.boards.iter().any(|b| b.id.as_str() == id)
            || boards_dir.join(format!("{id}.html")).exists()
    };
    let id = BoardId::try_from(canvas_id_from_title(title, taken)?.as_str())
        .map_err(|err| invalid("title", err.to_string()))?;
    let file = paths.resolve_board(&id)?;
    write_atomic(&file, NEW_BOARD.as_bytes())?;
    index.boards.insert(
        at,
        IndexBoard {
            id: id.clone(),
            title: title.to_owned(),
            file: format!("{BOARDS_DIR}/{id}.html"),
            width,
            height: None,
        },
    );
    Ok(id)
}

fn trash_paths(
    paths: &CanvasPaths,
    board: &BoardId,
    at_ms: UnixMs,
) -> Result<(PathBuf, PathBuf), CanvasError> {
    let html = paths.resolve(&format!("{TRASH_DIR}/{board}-{at_ms}.html"))?;
    let note = paths.resolve(&format!("{TRASH_DIR}/{board}-{at_ms}.json"))?;
    Ok((html, note))
}

pub fn remove_board_to_trash(
    paths: &CanvasPaths,
    index: &mut Index,
    board: &BoardId,
    at_ms: UnixMs,
) -> Result<(), CanvasError> {
    let at = board_position(index, board)?;
    ensure_dir(paths, TRASH_DIR)?;
    let (html, note) = trash_paths(paths, board, at_ms)?;
    let entry = index.boards[at].clone();
    let after = at
        .checked_sub(1)
        .and_then(|before| index.boards.get(before))
        .map(|b| b.id.clone());
    let text = serde_json::to_string(&TrashNote {
        board: entry,
        after,
    })
    .map_err(|err| invalid("trash", err.to_string()))?;
    write_atomic(&note, text.as_bytes())?;
    let file = paths.resolve_board(board)?;
    if file.exists() {
        std::fs::rename(&file, &html).map_err(|err| io(&file, err))?;
    } else {
        write_atomic(&html, b"")?;
    }
    index.boards.remove(at);
    if let Ok(dir) = paths.resolve(TRASH_DIR) {
        prune_trash(&dir);
    }
    Ok(())
}

fn prune_trash(dir: &Path) {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return;
    };
    let mut groups: Vec<(UnixMs, String, u64)> = Vec::new();
    for entry in entries.flatten() {
        let Ok(name) = entry.file_name().into_string() else {
            continue;
        };
        let Some(stem) = name
            .strip_suffix(".html")
            .or_else(|| name.strip_suffix(".json"))
        else {
            continue;
        };
        let Some(at_ms) = stem
            .rsplit_once('-')
            .and_then(|(_, ms)| ms.parse::<UnixMs>().ok())
        else {
            continue;
        };
        let size = entry.metadata().map_or(0, |meta| meta.len());
        match groups.iter_mut().find(|(_, known, _)| known == stem) {
            Some(group) => group.2 += size,
            None => groups.push((at_ms, stem.to_owned(), size)),
        }
    }
    groups.sort_by_key(|group| std::cmp::Reverse(group.0));
    let mut bytes = 0u64;
    for (kept, (_, stem, size)) in groups.into_iter().enumerate() {
        bytes += size;
        if kept < TRASH_KEEP && bytes <= TRASH_MAX_BYTES {
            continue;
        }
        for ext in ["html", "json"] {
            let _ = std::fs::remove_file(dir.join(format!("{stem}.{ext}")));
        }
    }
}

pub fn restore_board_from_trash(
    paths: &CanvasPaths,
    index: &mut Index,
    board: &BoardId,
    at_ms: UnixMs,
) -> Result<String, CanvasError> {
    if index.boards.iter().any(|b| b.id == *board) {
        return Err(invalid(
            "board",
            format!("a board {board} exists again; remove or rename it first"),
        ));
    }
    if index.boards.len() >= BOARDS_MAX {
        return Err(CanvasError::TooLarge {
            what: "a canvas with more boards".to_owned(),
            max: BOARDS_MAX as u64,
        });
    }
    let (html, note) = trash_paths(paths, board, at_ms)?;
    let note_text = read_capped(&note, INDEX_MAX_BYTES, "the trash note")?;
    let note_value: TrashNote =
        serde_json::from_str(&note_text).map_err(|err| invalid("trash", err.to_string()))?;
    let text = read_capped(&html, BOARD_MAX_BYTES, "the removed board")?;
    ensure_dir(paths, BOARDS_DIR)?;
    let file = paths.resolve_board(board)?;
    std::fs::rename(&html, &file).map_err(|err| io(&html, err))?;
    let _ = std::fs::remove_file(&note);
    let at = note_value
        .after
        .as_ref()
        .and_then(|after| index.boards.iter().position(|b| b.id == *after))
        .map_or(0, |found| found + 1);
    index
        .boards
        .insert(at.min(index.boards.len()), note_value.board);
    Ok(text)
}

pub fn comment_add(
    index: &mut Index,
    board: &BoardId,
    node: Option<&str>,
    text: &str,
    by: EditBy,
    at_ms: UnixMs,
) -> Result<u32, CanvasError> {
    board_position(index, board)?;
    let text = text.trim();
    if text.is_empty() || text.chars().count() > COMMENT_MAX_CHARS {
        return Err(invalid(
            "text",
            format!("1 to {COMMENT_MAX_CHARS} characters"),
        ));
    }
    if index.comments.len() >= COMMENTS_MAX {
        return Err(CanvasError::TooLarge {
            what: "a canvas with more comments".to_owned(),
            max: COMMENTS_MAX as u64,
        });
    }
    let id = index
        .next_comment
        .max(index.comments.iter().map(|c| c.id + 1).max().unwrap_or(1))
        .max(1);
    index.comments.push(IndexComment {
        id,
        board: board.clone(),
        node: node.map(str::to_owned),
        text: text.to_owned(),
        by,
        at_ms,
        resolved: false,
    });
    index.next_comment = id + 1;
    Ok(id)
}

pub fn comment_resolve(index: &mut Index, comment: u32, resolved: bool) -> Result<(), CanvasError> {
    let found = index
        .comments
        .iter_mut()
        .find(|c| c.id == comment)
        .ok_or_else(|| CanvasError::NotFound {
            what: format!("comment {comment}"),
            valid: Vec::new(),
        })?;
    found.resolved = resolved;
    Ok(())
}
