mod clean;
mod lines;
mod split;

use clean::clean;
use lines::{Kind, classify, closes_fence};
use split::Splitter;

pub const REST_NOTE: &str = "The rest is on the screen.";
const MOST_CHARACTERS: usize = 600;
const MOST_ITEMS: usize = 3;
const LONGEST_LINE: usize = 400;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Line {
    Prose,
    Item,
    Skip,
}

#[derive(Debug, Default)]
struct List {
    items: Vec<String>,
    count: usize,
    after_blank: bool,
}

#[derive(Debug, Default)]
pub struct SentenceFeed {
    seen: usize,
    said: usize,
    full: bool,
    line: String,
    mode: Option<Line>,
    fence: Option<(char, usize)>,
    opened_fence: bool,
    html: bool,
    list: Option<List>,
    prose: Splitter,
    out: Vec<String>,
}

impl SentenceFeed {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn take(&mut self, markdown: &str, done: bool) -> Vec<String> {
        let fresh = markdown.get(self.seen..).unwrap_or_default();
        self.seen += fresh.len();
        for c in fresh.chars() {
            self.push(c);
        }
        if done {
            self.finish();
        }
        std::mem::take(&mut self.out)
    }

    fn push(&mut self, c: char) {
        match c {
            '\r' => {}
            '\n' => self.end_line(),
            _ if self.full => {}
            _ => {
                if self.line.len() < LONGEST_LINE {
                    self.line.push(c);
                }
                match self.mode {
                    Some(Line::Prose) => {
                        self.prose.push(c);
                        self.voice();
                    }
                    Some(Line::Item) => self.extend_item(c),
                    Some(Line::Skip) => {}
                    None if self.fence.is_some() => {}
                    None => {
                        if let Some(kind) = self.classify(false) {
                            self.enter(kind);
                        }
                    }
                }
            }
        }
    }

    fn classify(&self, complete: bool) -> Option<Kind> {
        classify(
            &self.line,
            complete,
            self.prose.is_empty() && self.list.is_none(),
        )
    }

    fn extend_item(&mut self, c: char) {
        if let Some(list) = &mut self.list
            && list.count <= MOST_ITEMS
            && let Some(item) = list.items.last_mut()
        {
            item.push(c);
        }
    }

    fn enter(&mut self, kind: Kind) {
        if self.html && kind != Kind::Blank {
            self.mode = Some(Line::Skip);
            return;
        }
        self.mode = Some(Line::Skip);
        match kind {
            Kind::Blank => {
                self.html = false;
                self.end_prose();
                if let Some(list) = &mut self.list {
                    list.after_blank = true;
                }
            }
            Kind::Fence(mark, length) => {
                self.end_prose();
                self.fence = Some((mark, length));
                self.opened_fence = true;
            }
            Kind::Html => {
                self.end_blocks();
                self.html = true;
            }
            Kind::Silent => self.end_blocks(),
            Kind::Item(from) => {
                self.end_prose();
                let list = self.list.get_or_insert_default();
                list.count += 1;
                list.after_blank = false;
                if list.count <= MOST_ITEMS {
                    list.items.push(self.line[from..].to_owned());
                } else {
                    list.items.clear();
                }
                self.mode = Some(Line::Item);
            }
            Kind::Text { from, indented } => {
                if self
                    .list
                    .as_ref()
                    .is_some_and(|list| list.after_blank && !indented)
                {
                    self.end_list();
                }
                let text = self.line[from..].to_owned();
                if self.list.is_some() {
                    self.extend_item(' ');
                    text.chars().for_each(|c| self.extend_item(c));
                    self.mode = Some(Line::Item);
                } else {
                    text.chars().for_each(|c| self.prose.push(c));
                    self.voice();
                    self.mode = Some(Line::Prose);
                }
            }
        }
    }

    fn end_line(&mut self) {
        if let Some((mark, length)) = self.fence {
            let inline = self.opened_fence
                && mark == '`'
                && self
                    .line
                    .trim_start_matches([' ', '\t', '>'])
                    .trim_start_matches('`')
                    .contains('`');
            if inline || (!self.opened_fence && closes_fence(&self.line, mark, length)) {
                self.fence = None;
            }
            self.opened_fence = false;
        } else if self.mode.is_none()
            && !self.full
            && let Some(kind) = self.classify(true)
        {
            self.enter(kind);
        }
        if self.mode == Some(Line::Prose) {
            self.prose.push('\n');
            self.voice();
        }
        self.line.clear();
        self.mode = None;
    }

    fn finish(&mut self) {
        if self.mode.is_none()
            && self.fence.is_none()
            && !self.full
            && let Some(kind) = self.classify(true)
        {
            self.enter(kind);
        }
        self.end_blocks();
        self.line.clear();
        self.mode = None;
        self.fence = None;
        self.opened_fence = false;
        self.html = false;
    }

    fn end_blocks(&mut self) {
        self.end_prose();
        self.end_list();
    }

    fn end_prose(&mut self) {
        self.prose.end();
        self.voice();
    }

    fn end_list(&mut self) {
        let Some(list) = self.list.take() else {
            return;
        };
        for item in list.items {
            item.chars().for_each(|c| self.prose.push(c));
            self.end_prose();
        }
    }

    fn voice(&mut self) {
        for raw in self.prose.ready() {
            if self.full {
                return;
            }
            let Some(sentence) = clean(&raw) else {
                continue;
            };
            let length = sentence.chars().count();
            if self.said > 0 && self.said + length > MOST_CHARACTERS {
                self.full = true;
                self.out.push(REST_NOTE.to_owned());
                return;
            }
            self.said += length;
            self.out.push(sentence);
        }
    }
}
