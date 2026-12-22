use std::path::Path;

use unicode_segmentation::UnicodeSegmentation;

use crate::editor::document::{Document, EditError, OpenError, SaveError, SaveMode, SaveOutcome};
use crate::editor::find::FindState;
use crate::editor::gutter::GutterMarks;
use crate::editor::jobs::{GutterJob, HighlightJob};
use crate::syntax::{HighlightedCode, language_for_path};
use crate::workspace::{DirtyBuffer, TabSnapshot};

pub struct Editor {
    document: Document,
    cursor: usize,
    selection_anchor: Option<usize>,
    pub(crate) drag_anchor: Option<usize>,
    pub(crate) x_scroll_chars: usize,
    pub(crate) page_lines: usize,
    pub(crate) had_focus: bool,
    goal_column: Option<(usize, usize)>,
    reveal_frames: u8,
    highlight: HighlightJob,
    gutter: GutterJob,
    agent_base: Option<String>,
    agent_result_base: Option<String>,
    user_base: Option<String>,
    pub find: FindState,
    scroll_y: f32,
    pending_scroll_y: Option<f32>,
}

impl Editor {
    pub fn open(path: impl AsRef<Path>) -> Result<Self, OpenError> {
        let document = Document::open(path)?;
        Ok(Self::from_document(document))
    }

    pub fn from_document(document: Document) -> Self {
        let language = language_for_path(document.path());
        let initial = document.text();
        let gutter = GutterJob::new();
        gutter.bump_base();
        Self {
            highlight: HighlightJob::new(language),
            gutter,
            document,
            cursor: 0,
            selection_anchor: None,
            drag_anchor: None,
            x_scroll_chars: 0,
            page_lines: 20,
            had_focus: false,
            goal_column: None,
            reveal_frames: 0,
            agent_base: None,
            agent_result_base: None,
            user_base: Some(initial),
            find: FindState::default(),
            scroll_y: 0.0,
            pending_scroll_y: None,
        }
    }

    /// A dirty tab brought back from a parked project: the unsaved text, with the disk
    /// fingerprint it started from. The uncommitted gutter base is read again from git.
    pub fn from_unsaved(path: impl AsRef<Path>, buffer: &DirtyBuffer) -> Self {
        let document = Document::from_unsaved(
            path,
            &buffer.text,
            buffer.line_ending,
            buffer.bom,
            buffer.disk_hash,
        );
        let mut editor = Self::from_document(document);
        editor.clear_uncommitted_base();
        editor
    }

    /// This tab as the parked-workspace snapshot keeps it. `path` is what the snapshot
    /// stores (relative to the project root when inside it).
    pub fn park(&self, path: std::path::PathBuf) -> TabSnapshot {
        let dirty = (self.document.is_dirty() && self.document.read_only().is_none()).then(|| {
            DirtyBuffer {
                text: self.document.text(),
                disk_hash: self.document.disk_fingerprint(),
                line_ending: self.document.line_ending(),
                bom: self.document.has_bom(),
            }
        });
        TabSnapshot {
            path,
            cursor: self.cursor,
            selection_anchor: self
                .selection_anchor
                .filter(|anchor| *anchor != self.cursor),
            scroll_y: self.scroll_y,
            x_scroll_chars: self.x_scroll_chars,
            find: self.find.park(),
            history: None,
            dirty,
        }
    }

    pub fn park_with_history(&self, path: std::path::PathBuf) -> TabSnapshot {
        let mut snapshot = self.park(path);
        snapshot.history = self.document.park_history();
        snapshot
    }

    pub fn restore_view(&mut self, snapshot: &TabSnapshot) {
        let len = self.document.len_chars();
        self.cursor = snapshot.cursor.min(len);
        self.selection_anchor = snapshot.selection_anchor.map(|anchor| anchor.min(len));
        self.x_scroll_chars = snapshot.x_scroll_chars;
        if snapshot.scroll_y > 0.0 {
            self.pending_scroll_y = Some(snapshot.scroll_y);
        }
        if let Some(find) = &snapshot.find {
            self.find.restore(find);
        }
        if let Some(history) = &snapshot.history {
            self.document.restore_history(history);
        }
    }

    pub fn scroll_y(&self) -> f32 {
        self.scroll_y
    }

    pub(crate) fn note_scroll_y(&mut self, offset: f32) {
        self.scroll_y = offset;
    }

    pub(crate) fn take_pending_scroll(&mut self) -> Option<f32> {
        self.pending_scroll_y.take()
    }

    /// Changes whenever something a parked snapshot keeps changes: text, cursor, scroll.
    pub fn view_fingerprint(&self) -> u64 {
        use std::hash::{Hash, Hasher};

        let mut hasher = std::collections::hash_map::DefaultHasher::new();
        self.document.path().hash(&mut hasher);
        self.document.change_revision().hash(&mut hasher);
        self.document.is_dirty().hash(&mut hasher);
        self.cursor.hash(&mut hasher);
        self.selection_anchor.hash(&mut hasher);
        (self.find.open, self.find.current, &self.find.query).hash(&mut hasher);
        ((self.scroll_y / 8.0) as i64).hash(&mut hasher);
        hasher.finish()
    }

    pub fn from_text(path: impl AsRef<Path>, text: &str) -> Self {
        Self::from_document(Document::from_text(path, text))
    }

    pub fn document(&self) -> &Document {
        &self.document
    }

    pub fn document_mut(&mut self) -> &mut Document {
        &mut self.document
    }

    /// Number of cached matches for the open find query. The cache is keyed by the
    /// document's monotonic change revision, query, and options.
    pub fn find_match_count(&mut self) -> usize {
        let document = &self.document;
        self.find.cached_matches(document).len()
    }

    /// Select the next (or previous) find match after (or before) the selection, wrapping
    /// at the ends, and scroll it into view. Returns false when nothing matches.
    pub fn select_find_match(&mut self, forward: bool) -> bool {
        let document = &self.document;
        let matches = self.find.cached_matches(document);
        if matches.is_empty() {
            return false;
        }
        let rope = document.rope();
        let chars: Vec<(usize, usize)> = matches
            .iter()
            .map(|m| (rope.byte_to_char(m.start), rope.byte_to_char(m.end)))
            .collect();
        let (start, end) = self.selection_range().unwrap_or((self.cursor, self.cursor));
        let index = if forward {
            chars
                .iter()
                .position(|&(s, e)| s > end || (s == end && e > s))
                .unwrap_or(0)
        } else {
            chars
                .iter()
                .rposition(|&(s, _)| s < start)
                .unwrap_or(chars.len() - 1)
        };
        let (match_start, match_end) = chars[index];
        self.find.current = index;
        self.selection_anchor = Some(match_start);
        self.cursor = match_end;
        self.reveal_frames = 3;
        true
    }

    pub fn cursor(&self) -> usize {
        self.cursor
    }

    pub fn selection_range(&self) -> Option<(usize, usize)> {
        let anchor = self.selection_anchor?;
        (anchor != self.cursor).then(|| (anchor.min(self.cursor), anchor.max(self.cursor)))
    }

    pub(crate) fn selection_anchor_index(&self) -> Option<usize> {
        self.selection_anchor
            .filter(|anchor| *anchor != self.cursor)
    }

    pub fn selected_text(&self) -> String {
        self.selection_range()
            .map(|(start, end)| self.document.slice_chars(start, end))
            .unwrap_or_default()
    }

    pub fn set_cursor(&mut self, cursor: usize, extend_selection: bool) {
        let cursor = cursor.min(self.document.len_chars());
        if extend_selection {
            if self.selection_anchor.is_none() {
                self.selection_anchor = Some(self.cursor);
            }
        } else {
            self.selection_anchor = None;
        }
        self.cursor = cursor;
    }

    pub fn reveal_line(&mut self, line: u32) {
        self.reveal_position(line, 1);
    }

    pub fn reveal_position(&mut self, line: u32, column: u32) {
        let line = (line as usize).saturating_sub(1);
        let column = (column as usize).saturating_sub(1);
        let index = self.document.char_index(line, column);
        self.set_cursor(index, false);
        self.reveal_frames = 3;
    }

    pub(crate) fn take_reveal(&mut self) -> bool {
        let pending = self.reveal_frames > 0;
        self.reveal_frames = self.reveal_frames.saturating_sub(1);
        pending
    }

    pub(crate) fn reveal_pending(&self) -> bool {
        self.reveal_frames > 0
    }

    pub fn select_all(&mut self) {
        self.selection_anchor = Some(0);
        self.cursor = self.document.len_chars();
    }

    pub fn insert_text(&mut self, text: &str) -> Result<usize, EditError> {
        let (start, end) = self.selection_range().unwrap_or((self.cursor, self.cursor));
        let cursor = self.document.replace_range(start, end, text)?;
        self.cursor = cursor;
        self.selection_anchor = None;
        Ok(cursor)
    }

    pub fn insert_newline_with_indent(&mut self) -> Result<usize, EditError> {
        let (line, _) = self.document.line_col(self.cursor);
        let text = self.document.line(line);
        let indent: String = text.chars().take_while(|ch| ch.is_whitespace()).collect();
        self.insert_text(&format!("\n{indent}"))
    }

    pub fn backspace(&mut self) -> Result<(), EditError> {
        if let Some((start, end)) = self.selection_range() {
            self.document.replace_range(start, end, "")?;
            self.cursor = start;
            self.selection_anchor = None;
            return Ok(());
        }
        if self.cursor == 0 {
            return Ok(());
        }
        let start = self.prev_grapheme(self.cursor);
        self.document.replace_range(start, self.cursor, "")?;
        self.cursor = start;
        Ok(())
    }

    pub fn delete_forward(&mut self) -> Result<(), EditError> {
        if let Some((start, end)) = self.selection_range() {
            self.document.replace_range(start, end, "")?;
            self.cursor = start;
            self.selection_anchor = None;
            return Ok(());
        }
        if self.cursor >= self.document.len_chars() {
            return Ok(());
        }
        let end = self.next_grapheme(self.cursor);
        self.document.replace_range(self.cursor, end, "")?;
        Ok(())
    }

    pub fn undo(&mut self) {
        if let Some(cursor) = self.document.undo() {
            self.cursor = cursor;
            self.selection_anchor = None;
        }
    }

    pub fn redo(&mut self) {
        if let Some(cursor) = self.document.redo() {
            self.cursor = cursor;
            self.selection_anchor = None;
        }
    }

    pub fn move_left(&mut self, extend: bool) {
        let next = self.prev_grapheme(self.cursor);
        self.set_cursor(next, extend);
    }

    pub fn move_right(&mut self, extend: bool) {
        let next = self.next_grapheme(self.cursor);
        self.set_cursor(next, extend);
    }

    pub fn move_vertical(&mut self, lines: isize, extend: bool) {
        let (line, column) = self.document.line_col(self.cursor);
        let wanted = match self.goal_column {
            Some((at, goal)) if at == self.cursor => goal,
            _ => column,
        };
        let last = self.document.len_lines().saturating_sub(1) as isize;
        let target = (line as isize + lines).clamp(0, last) as usize;
        let index = self.document.char_index(target, wanted);
        self.set_cursor(index, extend);
        self.goal_column = Some((self.cursor, wanted));
    }

    pub fn move_home_end(&mut self, end: bool, extend: bool) {
        let (line, column) = self.document.line_col(self.cursor);
        let target = if end {
            self.document.line_len_chars(line)
        } else {
            let first = self
                .document
                .line(line)
                .chars()
                .take_while(|ch| *ch == ' ' || *ch == '\t')
                .count();
            if column == first { 0 } else { first }
        };
        let index = self.document.char_index(line, target);
        self.set_cursor(index, extend);
    }

    pub fn save(&mut self) -> Result<SaveOutcome, SaveError> {
        self.save_with_mode(SaveMode::IfUnchangedOnDisk)
    }

    pub fn save_with_mode(&mut self, mode: SaveMode) -> Result<SaveOutcome, SaveError> {
        self.document.save(mode)
    }

    /// Reload from disk, discarding unsaved edits. The shell uses this only after an
    /// explicit user choice in the save-conflict bar.
    pub fn reload_discarding_changes(&mut self) -> Result<(), OpenError> {
        self.document.reload_discarding_changes()?;
        self.cursor = 0;
        self.selection_anchor = None;
        self.drag_anchor = None;
        self.x_scroll_chars = 0;
        Ok(())
    }

    pub fn set_agent_base(&mut self, text: impl Into<String>) {
        self.agent_base = Some(text.into());
        self.gutter.bump_base();
    }

    /// Set the checkpoint text immediately after the latest agent turn. While the turn
    /// is running there is no result checkpoint; the current buffer is the in-progress result.
    pub fn set_agent_result_base(&mut self, text: impl Into<String>) {
        self.agent_result_base = Some(text.into());
        self.gutter.bump_base();
    }

    pub fn clear_agent_result_base(&mut self) {
        self.agent_result_base = None;
        self.gutter.bump_base();
    }

    pub fn clear_agent_base(&mut self) {
        self.agent_base = None;
        self.agent_result_base = None;
        self.gutter.bump_base();
    }

    pub fn set_uncommitted_base(&mut self, text: impl Into<String>) {
        self.user_base = Some(text.into());
        self.gutter.bump_base();
    }

    pub fn clear_uncommitted_base(&mut self) {
        self.user_base = None;
        self.gutter.bump_base();
    }

    pub fn gutter_marks(&self) -> Option<&GutterMarks> {
        self.gutter.marks()
    }

    pub fn highlighted(&self) -> Option<&HighlightedCode> {
        self.highlight.highlighted()
    }

    pub fn highlight_pending(&self) -> bool {
        self.highlight.pending()
    }

    /// Whether the gutter input changed recently enough that a later frame is needed
    /// to submit or apply its worker result.
    pub(crate) fn gutter_needs_wakeup(&self) -> bool {
        self.gutter.needs_wakeup()
    }

    /// Service both background jobs. Called once per frame by the view.
    pub fn sync_background(&mut self) {
        let version = self.document.revision();
        let len_bytes = self.document.len_bytes();
        let rope = self.document.rope();
        self.highlight.sync(version, len_bytes, &rope);
        self.gutter.sync(
            version,
            &self.agent_base,
            &self.agent_result_base,
            &self.user_base,
            &rope,
        );
        self.highlight.poll();
        self.gutter.poll();
    }

    pub fn set_gutter_marks_for_test(&mut self, marks: GutterMarks) {
        self.gutter.set_marks_for_test(marks);
    }

    fn next_grapheme(&self, position: usize) -> usize {
        if position >= self.document.len_chars() {
            return self.document.len_chars();
        }
        let end = (position + 64).min(self.document.len_chars());
        let text = self.document.slice_chars(position, end);
        if let Some(grapheme) = text.graphemes(true).next() {
            return (position + grapheme.chars().count()).min(self.document.len_chars());
        }
        end
    }

    fn prev_grapheme(&self, position: usize) -> usize {
        if position == 0 {
            return 0;
        }
        let start = position.saturating_sub(64);
        let text = self.document.slice_chars(start, position);
        let offset = position - start;
        let mut cursor = 0;
        let mut grapheme_start = 0;
        for grapheme in text.graphemes(true) {
            if cursor < offset {
                grapheme_start = cursor;
            }
            cursor += grapheme.chars().count();
        }
        start + grapheme_start
    }
}
