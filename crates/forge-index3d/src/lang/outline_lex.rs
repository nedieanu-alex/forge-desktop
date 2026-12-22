#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Dialect {
    Go,
    Java,
    Kotlin,
    C,
    Cpp,
    CSharp,
    Php,
    Swift,
    Ruby,
    Sql,
    Shell,
    PowerShell,
    Proto,
    GraphQl,
    Css,
    Scss,
}

impl Dialect {
    pub fn of(path: &str) -> Option<Dialect> {
        let ext = path.rsplit_once('.')?.1.to_ascii_lowercase();
        Some(match ext.as_str() {
            "go" => Dialect::Go,
            "java" => Dialect::Java,
            "kt" | "kts" => Dialect::Kotlin,
            "c" => Dialect::C,
            "h" | "cc" | "cpp" | "cxx" | "hh" | "hpp" | "hxx" => Dialect::Cpp,
            "cs" => Dialect::CSharp,
            "php" => Dialect::Php,
            "swift" => Dialect::Swift,
            "rb" => Dialect::Ruby,
            "sql" => Dialect::Sql,
            "sh" | "bash" => Dialect::Shell,
            "ps1" | "psm1" => Dialect::PowerShell,
            "proto" => Dialect::Proto,
            "graphql" | "gql" => Dialect::GraphQl,
            "css" => Dialect::Css,
            "scss" => Dialect::Scss,
            _ => return None,
        })
    }

    fn slash_comments(self) -> bool {
        matches!(
            self,
            Dialect::Go
                | Dialect::Java
                | Dialect::Kotlin
                | Dialect::C
                | Dialect::Cpp
                | Dialect::CSharp
                | Dialect::Php
                | Dialect::Swift
                | Dialect::Proto
                | Dialect::Scss
        )
    }

    fn block_comments(self) -> bool {
        self.slash_comments() || matches!(self, Dialect::Sql | Dialect::Css)
    }

    fn hash_comments(self) -> bool {
        matches!(
            self,
            Dialect::Php | Dialect::Ruby | Dialect::Shell | Dialect::PowerShell | Dialect::GraphQl
        )
    }

    fn preprocessor(self) -> bool {
        matches!(self, Dialect::C | Dialect::Cpp | Dialect::CSharp)
    }

    fn triple_quotes(self) -> bool {
        matches!(
            self,
            Dialect::Java | Dialect::Kotlin | Dialect::Swift | Dialect::CSharp | Dialect::GraphQl
        )
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum T {
    Word,
    Str,
    Punct,
}

#[derive(Debug, Clone, Copy)]
pub struct Tok {
    pub t: T,
    pub a: usize,
    pub b: usize,
    pub line: u32,
    pub end_line: u32,
}

#[derive(Debug, Clone, Copy)]
pub struct Comment {
    pub a: usize,
    pub b: usize,
    pub line: u32,
    pub end_line: u32,
    pub own_line: bool,
}

#[derive(Debug, Clone, Copy)]
pub struct Directive {
    pub a: usize,
    pub b: usize,
    pub line: u32,
    pub end_line: u32,
}

#[derive(Debug, Default)]
pub struct Lexed {
    pub toks: Vec<Tok>,
    pub comments: Vec<Comment>,
    pub directives: Vec<Directive>,
}

struct Lexer<'a> {
    s: &'a [u8],
    d: Dialect,
    i: usize,
    line: u32,
    line_has_code: bool,
    out: Lexed,
    heredocs: Vec<(Vec<u8>, bool)>,
    branches: Vec<bool>,
    php_code: bool,
}

fn word_start(c: u8) -> bool {
    c.is_ascii_alphabetic() || c == b'_' || c >= 0x80
}

fn word_byte(c: u8) -> bool {
    c.is_ascii_alphanumeric() || c == b'_' || c >= 0x80
}

impl Lexer<'_> {
    fn at(&self, k: usize) -> u8 {
        self.s.get(self.i + k).copied().unwrap_or(0)
    }

    fn starts(&self, p: &[u8]) -> bool {
        self.s[self.i.min(self.s.len())..].starts_with(p)
    }

    fn advance_to(&mut self, end: usize) {
        let end = end.min(self.s.len());
        if end > self.i {
            self.line += self.s[self.i..end].iter().filter(|b| **b == b'\n').count() as u32;
            self.i = end;
        }
    }

    fn find(&self, from: usize, p: &[u8]) -> Option<usize> {
        self.s
            .get(from..)?
            .windows(p.len().max(1))
            .position(|w| w == p)
            .map(|k| from + k)
    }

    fn eol(&self) -> usize {
        self.find(self.i, b"\n").unwrap_or(self.s.len())
    }

    fn skipping(&self) -> bool {
        self.branches.iter().any(|b| *b)
    }

    fn push(&mut self, t: T, a: usize, b: usize, line: u32) {
        self.line_has_code = true;
        if !self.skipping() {
            self.out.toks.push(Tok {
                t,
                a,
                b,
                line,
                end_line: self.line,
            });
        }
    }

    fn comment(&mut self, end: usize) {
        let (a, line) = (self.i, self.line);
        let own_line = !self.line_has_code;
        self.advance_to(end);
        let mut b = self.i;
        while b > a && matches!(self.s[b - 1], b'\n' | b'\r') {
            b -= 1;
        }
        let trailing = self.s[b..self.i].iter().filter(|c| **c == b'\n').count() as u32;
        self.out.comments.push(Comment {
            a,
            b,
            line,
            end_line: self.line - trailing,
            own_line,
        });
    }

    fn quoted_end(&self, from: usize, quote: u8, esc: u8, depth: u8) -> usize {
        let mut i = from;
        while i < self.s.len() {
            let c = self.s[i];
            let next = self.s.get(i + 1).copied().unwrap_or(0);
            if esc != 0 && c == esc {
                if self.d == Dialect::Swift && next == b'(' && depth < 8 {
                    i = self.nested_end(i + 2, b'(', b')', depth + 1);
                    continue;
                }
                i += 2;
                continue;
            }
            if c == quote {
                return i + 1;
            }
            let interp = quote == b'"' && depth < 8;
            if interp
                && c == b'$'
                && next == b'{'
                && matches!(self.d, Dialect::Kotlin | Dialect::Shell)
            {
                i = self.nested_end(i + 2, b'{', b'}', depth + 1);
                continue;
            }
            if interp
                && c == b'$'
                && next == b'('
                && matches!(self.d, Dialect::Shell | Dialect::PowerShell)
            {
                i = self.nested_end(i + 2, b'(', b')', depth + 1);
                continue;
            }
            if interp && c == b'#' && next == b'{' && self.d == Dialect::Ruby {
                i = self.nested_end(i + 2, b'{', b'}', depth + 1);
                continue;
            }
            i += 1;
        }
        self.s.len()
    }

    fn nested_end(&self, from: usize, open: u8, close: u8, depth: u8) -> usize {
        let mut i = from;
        let mut level = 1;
        let esc = if self.d == Dialect::PowerShell {
            b'`'
        } else {
            b'\\'
        };
        while i < self.s.len() {
            let c = self.s[i];
            if c == b'"' || c == b'\'' {
                i = self.quoted_end(i + 1, c, esc, depth);
                continue;
            }
            if c == open {
                level += 1;
            } else if c == close {
                level -= 1;
                if level == 0 {
                    return i + 1;
                }
            }
            i += 1;
        }
        self.s.len()
    }

    fn string(&mut self, end: usize) {
        let (a, line) = (self.i, self.line);
        self.advance_to(end);
        self.push(T::Str, a, self.i, line);
    }

    fn csharp_string(&mut self) -> bool {
        let mut k = 0;
        let (mut verbatim, mut interp) = (false, false);
        while matches!(self.at(k), b'$' | b'@') {
            verbatim |= self.at(k) == b'@';
            interp |= self.at(k) == b'$';
            k += 1;
        }
        if self.at(k) != b'"' {
            return false;
        }
        let start = self.i + k;
        let quotes = self.s[start..].iter().take_while(|c| **c == b'"').count();
        if quotes >= 3 && !verbatim {
            let fence = vec![b'"'; quotes];
            let end = self
                .find(start + quotes, &fence)
                .map_or(self.s.len(), |e| e + quotes);
            self.string(end);
            return true;
        }
        let mut i = start + 1;
        while i < self.s.len() {
            let c = self.s[i];
            let next = self.s.get(i + 1).copied().unwrap_or(0);
            if !verbatim && c == b'\\' {
                i += 2;
                continue;
            }
            if c == b'"' {
                if verbatim && next == b'"' {
                    i += 2;
                    continue;
                }
                break;
            }
            if interp && c == b'{' {
                if next == b'{' {
                    i += 2;
                    continue;
                }
                i = self.nested_end(i + 1, b'{', b'}', 1);
                continue;
            }
            i += 1;
        }
        self.string(i + 1);
        true
    }

    fn heredoc_opener(&mut self) -> bool {
        let skip = match self.d {
            Dialect::Php if self.starts(b"<<<") => 3,
            Dialect::Shell if self.starts(b"<<") && self.at(2) != b'<' => 2,
            Dialect::Ruby if self.starts(b"<<~") || self.starts(b"<<-") => 3,
            Dialect::Ruby if self.starts(b"<<") && self.at(2).is_ascii_uppercase() => 2,
            _ => return false,
        };
        let mut k = self.i + skip;
        let indented = self.d != Dialect::Shell || self.s.get(k) == Some(&b'-');
        if self.s.get(k) == Some(&b'-') {
            k += 1;
        }
        while self.s.get(k) == Some(&b' ') {
            k += 1;
        }
        if matches!(self.s.get(k), Some(b'"' | b'\'' | b'\\')) {
            k += 1;
        }
        let start = k;
        while self.s.get(k).is_some_and(|c| word_byte(*c)) {
            k += 1;
        }
        if k == start || !word_start(self.s[start]) {
            return false;
        }
        let tag = self.s[start..k].to_vec();
        if matches!(self.s.get(k), Some(b'"' | b'\'')) {
            k += 1;
        }
        self.heredocs.push((tag, indented));
        let (a, line) = (self.i, self.line);
        self.advance_to(k);
        self.push(T::Str, a, k, line);
        true
    }

    fn heredoc_bodies(&mut self) {
        let docs = std::mem::take(&mut self.heredocs);
        for (tag, indented) in docs {
            while self.i < self.s.len() {
                let end = self.eol();
                let mut text = &self.s[self.i..end];
                if indented {
                    text = text.trim_ascii_start();
                }
                let closes =
                    text.starts_with(&tag) && !text.get(tag.len()).is_some_and(|c| word_byte(*c));
                if closes && self.d == Dialect::Php {
                    let at = self.find(self.i, &tag).unwrap_or(self.i);
                    self.advance_to(at + tag.len());
                    self.line_has_code = true;
                    break;
                }
                self.advance_to(end + 1);
                if closes {
                    break;
                }
            }
        }
    }

    fn directive(&mut self) {
        let (a, line) = (self.i, self.line);
        let mut end = self.eol();
        while end < self.s.len() && self.s[..end].trim_ascii_end().ends_with(b"\\") {
            end = self.find(end + 1, b"\n").unwrap_or(self.s.len());
        }
        let body = self.s[a + 1..end].trim_ascii_start();
        let word: Vec<u8> = body
            .iter()
            .copied()
            .take_while(u8::is_ascii_alphabetic)
            .collect();
        match word.as_slice() {
            b"if" | b"ifdef" | b"ifndef" => {
                let zero = word == b"if" && body[2..].trim_ascii() == b"0";
                self.branches.push(zero);
            }
            b"else" | b"elif" => {
                if let Some(top) = self.branches.last_mut() {
                    *top = !*top;
                }
            }
            b"endif" => {
                self.branches.pop();
            }
            _ => {}
        }
        self.advance_to(end);
        if !self.skipping() && matches!(word.as_slice(), b"include" | b"define") {
            self.out.directives.push(Directive {
                a,
                b: end,
                line,
                end_line: self.line,
            });
        }
    }

    fn regex_allowed(&self) -> bool {
        self.out.toks.last().is_none_or(|t| {
            let text = &self.s[t.a..t.b];
            matches!(
                text,
                b"(" | b"," | b"=" | b"~" | b"[" | b"{" | b"|" | b"&" | b"!"
            ) || matches!(text, b"when" | b"if" | b"unless" | b"and" | b"or")
                || t.line != self.line
        })
    }

    fn step(&mut self) {
        let c = self.at(0);
        let d = self.d;
        if c == b'\n' {
            self.advance_to(self.i + 1);
            self.line_has_code = false;
            if !self.heredocs.is_empty() {
                self.heredoc_bodies();
            }
            return;
        }
        if c.is_ascii_whitespace() {
            self.i += 1;
            return;
        }
        if d == Dialect::Php && !self.php_code {
            let open = self.find(self.i, b"<?").unwrap_or(self.s.len());
            self.advance_to(open);
            let skip = if self.starts(b"<?php") { 5 } else { 2 };
            let skip = if self.starts(b"<?=") { 3 } else { skip };
            self.advance_to(self.i + skip);
            self.php_code = true;
            return;
        }
        if d == Dialect::Php && self.starts(b"?>") {
            self.i += 2;
            self.php_code = false;
            return;
        }
        if d.preprocessor() && c == b'#' && !self.line_has_code {
            self.directive();
            return;
        }
        if d.slash_comments() && self.starts(b"//") {
            self.comment(self.eol());
            return;
        }
        if d.block_comments() && self.starts(b"/*") {
            let nests = matches!(d, Dialect::Kotlin | Dialect::Swift);
            let mut k = self.i + 2;
            let mut level = 1;
            while k < self.s.len() && level > 0 {
                if self.s[k..].starts_with(b"*/") {
                    level -= 1;
                    k += 2;
                } else if nests && self.s[k..].starts_with(b"/*") {
                    level += 1;
                    k += 2;
                } else {
                    k += 1;
                }
            }
            self.comment(k);
            return;
        }
        if d == Dialect::Sql && self.starts(b"--") {
            self.comment(self.eol());
            return;
        }
        if d == Dialect::PowerShell && self.starts(b"<#") {
            let end = self.find(self.i + 2, b"#>").map_or(self.s.len(), |e| e + 2);
            self.comment(end);
            return;
        }
        if d == Dialect::Ruby && !self.line_has_code && self.starts(b"=begin") {
            let end = self.find(self.i, b"\n=end").map_or(self.s.len(), |e| e + 5);
            self.comment(end);
            return;
        }
        if d == Dialect::Ruby && !self.line_has_code && self.starts(b"__END__") {
            self.advance_to(self.s.len());
            return;
        }
        let shell_word_before = d == Dialect::Shell
            && self.i > 0
            && !matches!(
                self.s[self.i - 1],
                b' ' | b'\t' | b'\n' | b';' | b'&' | b'|' | b'('
            );
        if d.hash_comments()
            && c == b'#'
            && !shell_word_before
            && !(d == Dialect::Php && self.at(1) == b'[')
        {
            self.comment(self.eol());
            return;
        }
        if c == b'<' && self.heredoc_opener() {
            return;
        }
        if d == Dialect::PowerShell && c == b'@' && matches!(self.at(1), b'"' | b'\'') {
            let close = [b'\n', self.at(1), b'@'];
            let end = self
                .find(self.i + 2, &close)
                .map_or(self.s.len(), |e| e + 3);
            self.string(end);
            return;
        }
        if d == Dialect::CSharp && matches!(c, b'$' | b'@' | b'"') && self.csharp_string() {
            return;
        }
        if d.triple_quotes() && self.starts(b"\"\"\"") {
            let mut end = self
                .find(self.i + 3, b"\"\"\"")
                .map_or(self.s.len(), |e| e + 3);
            while self.s.get(end) == Some(&b'"') {
                end += 1;
            }
            self.string(end);
            return;
        }
        if d == Dialect::Sql && c == b'$' {
            let mut k = self.i + 1;
            while self.s.get(k).is_some_and(|c| word_byte(*c)) {
                k += 1;
            }
            if self.s.get(k) == Some(&b'$') {
                let tag = self.s[self.i..=k].to_vec();
                let end = self
                    .find(k + 1, &tag)
                    .map_or(self.s.len(), |e| e + tag.len());
                self.string(end);
                return;
            }
        }
        if d == Dialect::Sql && matches!(c, b'"' | b'`' | b'[') {
            let close = if c == b'[' { b']' } else { c };
            let end = self.find(self.i + 1, &[close]).unwrap_or(self.s.len());
            let (a, line) = (self.i + 1, self.line);
            self.advance_to(end + 1);
            self.push(T::Word, a, end, line);
            return;
        }
        if matches!(c, b'"' | b'\'') || c == b'`' && d != Dialect::PowerShell {
            let esc = match (d, c) {
                (Dialect::Go, b'`') | (Dialect::Shell, b'\'') | (Dialect::PowerShell, b'\'') => 0,
                (Dialect::Sql, _) => 0,
                (Dialect::PowerShell, _) => b'`',
                _ => b'\\',
            };
            let backtick_name = c == b'`' && matches!(d, Dialect::Kotlin | Dialect::Swift);
            if backtick_name {
                let end = self.find(self.i + 1, b"`").unwrap_or(self.s.len());
                let (a, line) = (self.i + 1, self.line);
                self.advance_to(end + 1);
                self.push(T::Word, a, end, line);
                return;
            }
            let end = self.quoted_end(self.i + 1, c, esc, 0);
            self.string(end);
            return;
        }
        if d == Dialect::Ruby && c == b'/' && self.regex_allowed() && self.at(1) != b' ' {
            let end = self.quoted_end(self.i + 1, b'/', b'\\', 8);
            if !self.s[self.i..end].contains(&b'\n') {
                self.string(end);
                return;
            }
        }
        if d == Dialect::Ruby && c == b'%' && self.regex_allowed() {
            let k = if self.at(1).is_ascii_alphabetic() {
                2
            } else {
                1
            };
            let close = match self.at(k) {
                b'(' => Some(b')'),
                b'[' => Some(b']'),
                b'{' => Some(b'}'),
                b'<' => Some(b'>'),
                _ => None,
            };
            if let Some(close) = close {
                let end = self.nested_end(self.i + k + 1, self.at(k), close, 8);
                self.string(end);
                return;
            }
        }
        if matches!(d, Dialect::Shell) && c == b'\\' || d == Dialect::PowerShell && c == b'`' {
            self.advance_to(self.i + 2);
            return;
        }
        if d == Dialect::Ruby && c == b'$' && !word_start(self.at(1)) {
            self.i += 2;
            return;
        }
        if d == Dialect::Cpp && self.starts(b"R\"") {
            let open = self.find(self.i + 2, b"(").unwrap_or(self.s.len());
            let mut close = vec![b')'];
            close.extend_from_slice(self.s.get(self.i + 2..open).unwrap_or(&[]));
            close.push(b'"');
            let end = self
                .find(open, &close)
                .map_or(self.s.len(), |e| e + close.len());
            self.string(end);
            return;
        }
        if c.is_ascii_digit() {
            let (a, line) = (self.i, self.line);
            let mut k = self.i + 1;
            while k < self.s.len()
                && (word_byte(self.s[k])
                    || self.s[k] == b'\'' && self.s.get(k + 1).is_some_and(u8::is_ascii_hexdigit))
            {
                k += 1;
            }
            self.i = k;
            self.push(T::Word, a, k, line);
            return;
        }
        if word_start(c) {
            let (a, line) = (self.i, self.line);
            let mut k = self.i + 1;
            let joiners: &[u8] = match d {
                Dialect::Shell => b"-:.",
                Dialect::PowerShell => b"-:",
                Dialect::Css | Dialect::Scss => b"-",
                _ => b"",
            };
            while k < self.s.len() {
                let c = self.s[k];
                let joined =
                    joiners.contains(&c) && self.s.get(k + 1).is_some_and(|n| word_byte(*n));
                let ruby_mark = d == Dialect::Ruby
                    && matches!(c, b'?' | b'!')
                    && self.s.get(k + 1) != Some(&b'=');
                if word_byte(c) || joined {
                    k += 1;
                } else if ruby_mark {
                    k += 1;
                    break;
                } else {
                    break;
                }
            }
            self.i = k;
            self.push(T::Word, a, k, line);
            return;
        }
        let two = [c, self.at(1)];
        let len = match &two {
            b"::" | b"->" | b"=>" | b"==" | b"!=" | b"<=" | b">=" | b"+=" | b"-=" | b"*="
            | b"/=" | b"|=" | b"&=" | b":=" | b"?." => 2,
            _ => 1,
        };
        let (a, line) = (self.i, self.line);
        self.i += len;
        self.push(T::Punct, a, self.i, line);
    }
}

pub fn lex(src: &[u8], d: Dialect) -> Lexed {
    let mut lx = Lexer {
        s: src,
        d,
        i: 0,
        line: 1,
        line_has_code: false,
        out: Lexed::default(),
        heredocs: Vec::new(),
        branches: Vec::new(),
        php_code: false,
    };
    while lx.i < src.len() {
        lx.step();
    }
    lx.out
}
