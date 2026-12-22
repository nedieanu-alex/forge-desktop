use crate::editor::document::EditError;
use crate::editor::state::Editor;
use crate::syntax::comment_tokens_for_path;

const INDENT: &str = "    ";

#[derive(Clone, Copy, PartialEq, Eq)]
enum CharClass {
    Newline,
    Space,
    Word,
    Punct,
}

fn class_of(ch: char) -> CharClass {
    if ch == '\n' {
        CharClass::Newline
    } else if ch.is_whitespace() {
        CharClass::Space
    } else if ch.is_alphanumeric() || ch == '_' {
        CharClass::Word
    } else {
        CharClass::Punct
    }
}

#[derive(Clone, Copy, Default)]
struct LineEdit {
    at: usize,
    delta: isize,
}

impl LineEdit {
    fn map(self, column: usize) -> usize {
        match self.delta {
            0 => column,
            d if d > 0 => {
                if column >= self.at {
                    column + d.unsigned_abs()
                } else {
                    column
                }
            }
            d => {
                if column <= self.at {
                    column
                } else {
                    self.at.max(column.saturating_sub(d.unsigned_abs()))
                }
            }
        }
    }
}

impl Editor {
    pub fn word_left_of(&self, position: usize) -> usize {
        let rope = self.document().rope();
        let mut index = position.min(rope.len_chars());
        if index == 0 {
            return 0;
        }
        if rope.get_char(index - 1) == Some('\n') {
            return index - 1;
        }
        while index > 0 && rope.get_char(index - 1).map(class_of) == Some(CharClass::Space) {
            index -= 1;
        }
        if index == 0 || rope.get_char(index - 1) == Some('\n') {
            return index;
        }
        let class = rope.get_char(index - 1).map(class_of);
        while index > 0 && rope.get_char(index - 1).map(class_of) == class {
            index -= 1;
        }
        index
    }

    pub fn word_right_of(&self, position: usize) -> usize {
        let rope = self.document().rope();
        let len = rope.len_chars();
        if position >= len {
            return len;
        }
        if rope.get_char(position) == Some('\n') {
            return position + 1;
        }
        let class = rope.get_char(position).map(class_of);
        let mut index = position;
        while index < len && rope.get_char(index).map(class_of) == class {
            index += 1;
        }
        while index < len && rope.get_char(index).map(class_of) == Some(CharClass::Space) {
            index += 1;
        }
        index
    }

    pub fn move_word(&mut self, forward: bool, extend: bool) {
        let target = if forward {
            self.word_right_of(self.cursor())
        } else {
            self.word_left_of(self.cursor())
        };
        self.set_cursor(target, extend);
    }

    pub fn delete_word(&mut self, forward: bool) -> Result<(), EditError> {
        if self.selection_range().is_some() {
            return if forward {
                self.delete_forward()
            } else {
                self.backspace()
            };
        }
        let cursor = self.cursor();
        let (start, end) = if forward {
            (cursor, self.word_right_of(cursor))
        } else {
            (self.word_left_of(cursor), cursor)
        };
        if start == end {
            return Ok(());
        }
        self.set_cursor(start, false);
        self.set_cursor(end, true);
        if forward {
            self.delete_forward()?;
            self.set_cursor(start, false);
            Ok(())
        } else {
            self.backspace()
        }
    }

    pub fn move_document_edge(&mut self, end: bool, extend: bool) {
        let target = if end { self.document().len_chars() } else { 0 };
        self.set_cursor(target, extend);
    }

    pub fn move_page(&mut self, down: bool, extend: bool) {
        let lines = self.page_lines.saturating_sub(1).max(1) as isize;
        self.move_vertical(if down { lines } else { -lines }, extend);
    }

    pub fn select_word_at(&mut self, index: usize) {
        let rope = self.document().rope();
        let len = rope.len_chars();
        let on = |at: usize| rope.get_char(at).filter(|ch| *ch != '\n').map(|_| at);
        let Some(at) = on(index.min(len)).or_else(|| index.checked_sub(1).and_then(on)) else {
            self.set_cursor(index, false);
            return;
        };
        let class = rope.get_char(at).map(class_of);
        let mut start = at;
        while start > 0 && rope.get_char(start - 1).map(class_of) == class {
            start -= 1;
        }
        let mut end = at + 1;
        while end < len && rope.get_char(end).map(class_of) == class {
            end += 1;
        }
        self.set_cursor(start, false);
        self.set_cursor(end, true);
    }

    pub fn select_line_at(&mut self, index: usize) {
        let (line, _) = self.document().line_col(index);
        let start = self.document().char_index(line, 0);
        let mut end = start + self.document().line_len_chars(line);
        if line + 1 < self.document().len_lines() {
            end += 1;
        }
        self.set_cursor(start, false);
        self.set_cursor(end, true);
    }

    fn block_lines(&self) -> (usize, usize) {
        let (start, end) = self
            .selection_range()
            .unwrap_or((self.cursor(), self.cursor()));
        let (first, _) = self.document().line_col(start);
        let (mut last, last_column) = self.document().line_col(end);
        if last > first && last_column == 0 {
            last -= 1;
        }
        (first, last)
    }

    pub fn tab(&mut self, outdent: bool) -> Result<(), EditError> {
        let (first, last) = self.block_lines();
        if !outdent && first == last {
            return self.insert_text(INDENT).map(|_| ());
        }
        let multi = last > first;
        let edit_line = |text: &str| -> (String, LineEdit) {
            if outdent {
                let removed = if text.starts_with('\t') {
                    1
                } else {
                    text.chars()
                        .take_while(|ch| *ch == ' ')
                        .count()
                        .min(INDENT.len())
                };
                (
                    text.chars().skip(removed).collect(),
                    LineEdit {
                        at: 0,
                        delta: -(removed as isize),
                    },
                )
            } else if text.is_empty() && multi {
                (String::new(), LineEdit::default())
            } else {
                (
                    format!("{INDENT}{text}"),
                    LineEdit {
                        at: 0,
                        delta: INDENT.len() as isize,
                    },
                )
            }
        };
        self.rewrite_lines(first, last, edit_line)
    }

    pub fn toggle_line_comment(&mut self) -> Result<bool, EditError> {
        let Some((open, close)) = comment_tokens_for_path(self.document().path()) else {
            return Ok(false);
        };
        let (first, last) = self.block_lines();
        let lines: Vec<String> = (first..=last).map(|l| self.document().line(l)).collect();
        let filled: Vec<&String> = lines.iter().filter(|l| !l.trim().is_empty()).collect();
        if filled.is_empty() {
            return Ok(true);
        }
        let indent_of = |text: &str| text.chars().take_while(|ch| ch.is_whitespace()).count();
        let commented = |text: &str| {
            let body = text.trim();
            body.starts_with(open) && (close.is_empty() || body.ends_with(close))
        };
        let uncomment = filled.iter().all(|line| commented(line));
        let column = filled.iter().map(|line| indent_of(line)).min().unwrap_or(0);
        let edit_line = |text: &str| -> (String, LineEdit) {
            if text.trim().is_empty() {
                return (text.to_owned(), LineEdit::default());
            }
            let chars: Vec<char> = text.chars().collect();
            if uncomment {
                let start = indent_of(text);
                let mut rest: String = chars[start + open.chars().count()..].iter().collect();
                let mut removed = open.chars().count();
                if rest.starts_with(' ') {
                    rest.remove(0);
                    removed += 1;
                }
                if !close.is_empty() {
                    let trimmed = rest.trim_end();
                    if let Some(body) = trimmed.strip_suffix(close) {
                        rest = body.trim_end().to_owned();
                    }
                }
                let kept: String = chars[..start].iter().collect();
                (
                    format!("{kept}{rest}"),
                    LineEdit {
                        at: start,
                        delta: -(removed as isize),
                    },
                )
            } else {
                let head: String = chars[..column].iter().collect();
                let tail: String = chars[column..].iter().collect();
                let text = if close.is_empty() {
                    format!("{head}{open} {tail}")
                } else {
                    format!("{head}{open} {} {close}", tail.trim_end())
                };
                (
                    text,
                    LineEdit {
                        at: column,
                        delta: open.chars().count() as isize + 1,
                    },
                )
            }
        };
        self.rewrite_lines(first, last, edit_line)?;
        Ok(true)
    }

    fn rewrite_lines(
        &mut self,
        first: usize,
        last: usize,
        edit_line: impl Fn(&str) -> (String, LineEdit),
    ) -> Result<(), EditError> {
        let anchor_at = self
            .selection_anchor_index()
            .map(|anchor| self.document().line_col(anchor));
        let cursor_at = self.document().line_col(self.cursor());
        let mut edits = Vec::new();
        let mut rebuilt = Vec::new();
        for line in first..=last {
            let (text, edit) = edit_line(&self.document().line(line));
            rebuilt.push(text);
            edits.push(edit);
        }
        let start = self.document().char_index(first, 0);
        let end = start
            + (first..=last)
                .map(|l| self.document().line_len_chars(l))
                .sum::<usize>()
            + (last - first);
        let new_text = rebuilt.join("\n");
        if self.document().slice_chars(start, end) == new_text {
            return Ok(());
        }
        self.document_mut().replace_range(start, end, &new_text)?;
        let moved = |(line, column): (usize, usize)| {
            let column = if (first..=last).contains(&line) {
                edits[line - first].map(column)
            } else {
                column
            };
            self.document().char_index(line, column)
        };
        match anchor_at {
            Some(anchor_at) => {
                let (a, c) = (moved(anchor_at), moved(cursor_at));
                self.set_cursor(a, false);
                self.set_cursor(c, true);
            }
            None => {
                let c = moved(cursor_at);
                self.set_cursor(c, false);
            }
        }
        Ok(())
    }
}
