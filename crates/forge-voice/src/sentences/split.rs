const LONG: usize = 240;
const TOO_LONG: usize = 320;
const SHORTEST_HEAD: usize = 60;
const SHORTEST_BEFORE_COLON: usize = 40;
const MOST_BYTES: usize = 4_000;
const CLOSERS: [char; 11] = ['"', '\'', '”', '’', '»', ')', ']', '*', '_', '~', '“'];
const OPENERS: [char; 11] = ['"', '\'', '“', '„', '«', '(', '[', '*', '_', '~', '‘'];
const NEVER_LAST: [&str; 26] = [
    "mr", "mrs", "ms", "dr", "prof", "vs", "cf", "approx", "bzw", "ca", "resp", "incl", "excl",
    "esp", "st", "dvs", "p.ex", "sig", "dl", "dna", "nr", "zb", "mme", "sra", "dott", "ing",
];
const BEFORE_A_NUMBER: [&str; 12] = [
    "no", "fig", "p", "pp", "pg", "vol", "ch", "sec", "art", "eq", "v", "ver",
];

#[derive(Debug, Default)]
pub(super) struct Splitter {
    raw: String,
    length: usize,
    ticks: usize,
    code: Option<(usize, usize)>,
    maybe: Option<usize>,
    comma: Option<usize>,
    gap: Option<usize>,
    ready: Vec<String>,
}

enum End {
    No,
    Maybe,
    Now,
}

impl Splitter {
    pub fn is_empty(&self) -> bool {
        self.raw.is_empty()
    }

    pub fn ready(&mut self) -> Vec<String> {
        std::mem::take(&mut self.ready)
    }

    pub fn push(&mut self, c: char) {
        if !c.is_whitespace() && !OPENERS.contains(&c) {
            self.decide(c);
        }
        if c == '`' {
            self.ticks += 1;
            self.add(c);
            return;
        }
        self.settle_ticks();
        if self.raw.len() > MOST_BYTES {
            return;
        }
        if c.is_whitespace() {
            self.space(c == '\n');
        } else {
            self.add(c);
            if self.code.is_none() {
                match c {
                    '。' | '！' | '？' => self.cut(self.raw.len()),
                    '、' | '，' => self.comma = Some(self.raw.len()),
                    _ => {}
                }
            }
        }
        self.keep_short();
    }

    pub fn end(&mut self) {
        self.settle_ticks();
        while let Some((start, length)) = self.code.take() {
            let tail = self.raw.split_off(start);
            self.length = self.raw.chars().count();
            self.comma = self.comma.filter(|at| *at <= start);
            self.gap = self.gap.filter(|at| *at <= start);
            for c in tail[length..].chars() {
                self.push(c);
            }
            self.settle_ticks();
        }
        self.cut(self.raw.len());
    }

    fn add(&mut self, c: char) {
        self.raw.push(c);
        self.length += 1;
    }

    fn settle_ticks(&mut self) {
        let run = std::mem::take(&mut self.ticks);
        if run == 0 {
            return;
        }
        match self.code {
            Some((_, length)) if length == run => self.code = None,
            Some(_) => {}
            None => self.code = Some((self.raw.len() - run, run)),
        }
    }

    fn space(&mut self, line_end: bool) {
        if self.raw.is_empty() {
            return;
        }
        if self.code.is_some() {
            self.add(' ');
            return;
        }
        let end = self.ending(line_end);
        if !self.raw.ends_with(' ') {
            let pause = self.raw.ends_with([',', ';', '–', '—']);
            self.add(' ');
            self.gap = Some(self.raw.len());
            if pause {
                self.comma = self.gap;
            }
        }
        match end {
            End::Now => self.cut(self.raw.len()),
            End::Maybe => self.maybe = Some(self.raw.len()),
            End::No => {}
        }
    }

    fn ending(&self, line_end: bool) -> End {
        let raw = self.raw.trim_end();
        if inside_image(raw) {
            return End::No;
        }
        let bare = raw.trim_end_matches(CLOSERS);
        match bare.chars().next_back() {
            Some('!' | '?') if bare.len() == raw.len() => End::Now,
            Some('.' | '…' | '!' | '?') => End::Maybe,
            Some(':') if line_end || self.length >= SHORTEST_BEFORE_COLON => End::Now,
            _ => End::No,
        }
    }

    fn decide(&mut self, next: char) {
        if let Some(at) = self.maybe.take()
            && sentence_ends(&self.raw[..at], next)
        {
            self.cut(at);
        }
    }

    fn keep_short(&mut self) {
        if self.length < LONG {
            return;
        }
        let free = self.code.map_or(self.raw.len(), |(start, _)| start);
        let usable = |at: &usize| *at <= free && self.raw[..*at].chars().count() >= SHORTEST_HEAD;
        let at = self.comma.filter(usable).or_else(|| {
            (self.length >= TOO_LONG)
                .then_some(self.gap)
                .flatten()
                .filter(usable)
        });
        if let Some(at) = at {
            self.cut(at);
        }
    }

    fn cut(&mut self, at: usize) {
        let tail = self.raw.split_off(at);
        let head = std::mem::replace(&mut self.raw, tail);
        self.length = self.raw.chars().count();
        self.code = self
            .code
            .map(|(start, run)| (start.saturating_sub(at), run));
        self.maybe = self.maybe.and_then(|maybe| maybe.checked_sub(at));
        self.comma = None;
        self.gap = self.raw.rfind(' ').map(|gap| gap + 1);
        if !head.trim().is_empty() {
            self.ready.push(head);
        }
    }
}

fn inside_image(raw: &str) -> bool {
    let Some(at) = raw.rfind("![") else {
        return false;
    };
    match raw[at..].split_once(']') {
        None => true,
        Some((_, target)) => target.starts_with('(') && !target.contains(')'),
    }
}

fn sentence_ends(head: &str, next: char) -> bool {
    let raw = head.trim_end();
    let bare = raw.trim_end_matches(CLOSERS);
    if next.is_lowercase() {
        return false;
    }
    if !bare.ends_with('.') || bare.len() != raw.len() {
        return true;
    }
    let word = bare
        .rsplit(char::is_whitespace)
        .next()
        .unwrap_or(bare)
        .trim_start_matches(OPENERS)
        .trim_end_matches('.');
    let single_letters = word != "I"
        && word.chars().next().is_some_and(char::is_alphabetic)
        && word.split('.').all(|part| {
            let mut letters = part.chars();
            letters.next().is_some_and(char::is_alphabetic) && letters.next().is_none()
        });
    let word = word.to_lowercase();
    !(single_letters
        || NEVER_LAST.contains(&word.as_str())
        || next.is_numeric() && BEFORE_A_NUMBER.contains(&word.as_str()))
}
