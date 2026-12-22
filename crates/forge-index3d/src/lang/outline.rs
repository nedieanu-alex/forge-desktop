use std::collections::HashMap;

pub use super::outline_lex::Dialect;
use super::outline_lex::{Lexed, T, Tok, lex};
use super::{
    Decl, Ex, MAX_DEPTH, MAX_EXTRA_NODES, Parsed, collapse, first_paragraph, line_start, text_file,
};
use crate::graph::{E_ENV, E_TRY, F_EXPORTED, F_METHOD, F_TEST, Kind, RawImport, RefKind};

const NOT_CALLS: &[&str] = &[
    "if",
    "for",
    "while",
    "switch",
    "return",
    "sizeof",
    "catch",
    "new",
    "else",
    "do",
    "case",
    "func",
    "fun",
    "function",
    "def",
    "class",
    "struct",
    "typeof",
    "defined",
    "alignof",
    "decltype",
    "static_assert",
    "lock",
    "using",
    "foreach",
    "when",
    "guard",
    "throw",
    "await",
    "yield",
    "and",
    "or",
    "not",
    "in",
    "is",
    "as",
    "unless",
    "elsif",
    "super",
    "this",
    "self",
];

const NOT_NAMES: &[&str] = &[
    "__declspec",
    "__attribute__",
    "alignas",
    "decltype",
    "noexcept",
    "if",
    "for",
    "while",
    "switch",
    "return",
    "catch",
    "sizeof",
    "synchronized",
    "using",
    "lock",
    "fixed",
    "foreach",
    "new",
];

const SQL_REFS: &[&str] = &["from", "join", "into", "update", "references"];

#[derive(Clone, Default)]
struct Scope {
    parent: u32,
    prefix: String,
    owner: String,
    module: String,
    in_type: bool,
    depth: u32,
}

impl Scope {
    fn deeper(&self) -> Scope {
        Scope {
            depth: self.depth + 1,
            ..self.clone()
        }
    }
}

enum Body {
    Brace(usize),
    End(usize),
}

struct Found<'n> {
    kind: Kind,
    name: &'n str,
    first: usize,
    last: usize,
    sig_end: usize,
    exported: bool,
    receiver: &'n str,
}

struct Out<'a> {
    ex: Ex<'a>,
    src: &'a [u8],
    d: Dialect,
    lx: Lexed,
    mate: Vec<usize>,
    doc_at: HashMap<u32, usize>,
}

pub fn parse(path: &str, src: &[u8]) -> Parsed {
    let Some(d) = Dialect::of(path) else {
        return text_file(path, src);
    };
    let lx = lex(src, d);
    let mut mate: Vec<usize> = (0..lx.toks.len()).collect();
    let mut braces = Vec::new();
    let mut parens = Vec::new();
    let mut balanced = true;
    for (i, t) in lx.toks.iter().enumerate() {
        match &src[t.a..t.b] {
            b"{" => braces.push(i),
            b"}" => match braces.pop() {
                Some(o) => mate[o] = i,
                None => balanced = false,
            },
            b"(" | b"[" => parens.push(i),
            b")" | b"]" => {
                if let Some(o) = parens.pop() {
                    mate[o] = i;
                }
            }
            _ => {}
        }
    }
    balanced &= braces.is_empty();
    let doc_at = lx
        .comments
        .iter()
        .enumerate()
        .filter(|(_, c)| c.own_line)
        .map(|(i, c)| (c.end_line, i))
        .collect();
    let mut out = Out {
        ex: Ex::new(path, src),
        src,
        d,
        lx,
        mate,
        doc_at,
    };
    let top = Scope::default();
    let len = out.lx.toks.len();
    match d {
        Dialect::Ruby => out.ruby(),
        Dialect::Sql => out.sql(),
        _ if !balanced => {}
        Dialect::Java | Dialect::C | Dialect::Cpp | Dialect::CSharp => out.members(0, len, &top),
        _ => out.keyword_members(0, len, &top),
    }
    out.imports();
    out.file_words();
    out.ex.finish()
}

impl<'a> Out<'a> {
    fn tok(&self, i: usize) -> &'a str {
        let src = self.src;
        self.lx
            .toks
            .get(i)
            .and_then(|t| std::str::from_utf8(&src[t.a..t.b]).ok())
            .unwrap_or("")
    }

    fn word(&self, i: usize) -> &'a str {
        if self.lx.toks.get(i).is_some_and(|t| t.t == T::Word) {
            self.tok(i)
        } else {
            ""
        }
    }

    fn line(&self, i: usize) -> u32 {
        self.lx.toks.get(i).map_or(u32::MAX, |t| t.line)
    }

    fn new_line(&self, i: usize) -> bool {
        i == 0 || i >= self.lx.toks.len() || self.lx.toks[i].line > self.lx.toks[i - 1].end_line
    }

    fn skip_group(&self, i: usize) -> usize {
        self.mate[i] + 1
    }

    fn skip_angles(&self, i: usize) -> usize {
        if self.tok(i) != "<" {
            return i;
        }
        let mut level = 0i32;
        let mut k = i;
        while k < self.lx.toks.len() && k < i + 200 {
            match self.tok(k) {
                "<" => level += 1,
                ">" | ">=" => level -= 1,
                ";" | "{" => return i + 1,
                _ => {}
            }
            k += 1;
            if level <= 0 {
                return k;
            }
        }
        i + 1
    }

    fn doc_start(&self, line: u32) -> (Vec<String>, Option<Tok>) {
        let mut at = line;
        let mut chain = Vec::new();
        while at > 1
            && let Some(i) = self.doc_at.get(&(at - 1))
        {
            let c = self.lx.comments[*i];
            if self.src[c.a..c.b].starts_with(b"#!") {
                break;
            }
            chain.push(c);
            at = c.line;
        }
        chain.reverse();
        let mut lines = Vec::new();
        for c in &chain {
            let text = String::from_utf8_lossy(&self.src[c.a..c.b]);
            for l in text.lines() {
                let l = l
                    .trim()
                    .trim_start_matches(['/', '*', '#', '-', '!'])
                    .trim_end_matches("*/")
                    .trim_end_matches("#>")
                    .replace("<summary>", "")
                    .replace("</summary>", "");
                let l = l.trim();
                let ruled = !l.is_empty() && !l.chars().any(char::is_alphanumeric);
                lines.push(if ruled { String::new() } else { l.to_string() });
            }
        }
        let start = chain.first().map(|c| Tok {
            t: T::Punct,
            a: c.a,
            b: c.b,
            line: c.line,
            end_line: c.end_line,
        });
        (lines, start)
    }

    fn emit(&mut self, f: Found<'_>, scope: &Scope) -> Option<u32> {
        if f.name.is_empty() || f.name.len() > 120 || self.ex.nodes.len() > MAX_EXTRA_NODES {
            return None;
        }
        let first = *self.lx.toks.get(f.first)?;
        let last = *self.lx.toks.get(f.last)?;
        let (doc, comment) = self.doc_start(first.line);
        let (sl, sa) = comment.map_or((first.line, first.a), |c| (c.line, c.a));
        let sig_b = self
            .lx
            .toks
            .get(f.sig_end)
            .map_or(last.b, |t| t.a)
            .max(first.a);
        let sig = String::from_utf8_lossy(&self.src[first.a..sig_b.min(first.a + 800)]);
        let sig = collapse(sig.trim_end().trim_end_matches(['{', ';']).trim_end(), 220);
        let (owner, qname) = if f.receiver.is_empty() {
            (scope.owner.clone(), format!("{}{}", scope.prefix, f.name))
        } else {
            (
                f.receiver.to_string(),
                format!("{}{}.{}", scope.prefix, f.receiver, f.name),
            )
        };
        let mut flags = 0;
        if f.exported {
            flags |= F_EXPORTED;
        }
        if f.kind == Kind::Fn && (scope.in_type || !f.receiver.is_empty()) {
            flags |= F_METHOD;
        }
        if sig.starts_with("@Test") || sig.starts_with("[Test") || sig.starts_with("[Fact") {
            flags |= F_TEST;
        }
        Some(self.ex.declare(Decl {
            kind: f.kind,
            name: f.name.to_string(),
            qname,
            sig,
            doc: first_paragraph(&doc, 240),
            lines: (sl, last.end_line),
            bytes: (line_start(self.src, sa as u32) as usize, last.b),
            parent: scope.parent,
            flags,
            module: scope.module.clone(),
            owner_type: owner,
        }))
    }

    fn inner(&self, scope: &Scope, idx: u32, name: &str, kind: Kind) -> Scope {
        let mut s = scope.clone();
        s.parent = idx;
        s.depth += 1;
        match kind {
            Kind::Module => {
                s.prefix = format!("{}{name}.", scope.prefix);
                s.module = if scope.module.is_empty() {
                    name.to_string()
                } else {
                    format!("{}.{name}", scope.module)
                };
                s.in_type = false;
            }
            _ => {
                s.prefix = format!("{}{name}.", scope.prefix);
                s.owner = name.to_string();
                s.in_type = true;
            }
        }
        s
    }

    fn body(&mut self, lo: usize, hi: usize, owner: u32) {
        for i in lo..hi.min(self.lx.toks.len()) {
            self.reference(i, owner);
        }
    }

    fn reference(&mut self, i: usize, owner: u32) {
        let Some(tok) = self.lx.toks.get(i).copied() else {
            return;
        };
        let text = self.tok(i);
        match tok.t {
            T::Str => self.ex.literal(owner, text),
            T::Punct => {}
            T::Word => {
                if text.starts_with(|c: char| c.is_ascii_digit()) {
                    return;
                }
                self.ex.ident(owner, text);
                match text {
                    "throw" | "raise" | "try" | "rescue" | "recover" => {
                        self.ex.effect(owner, E_TRY);
                    }
                    "Getenv" | "getenv" | "GetEnvironmentVariable" | "ENV" => {
                        self.ex.effect(owner, E_ENV);
                    }
                    _ => {}
                }
                let prev = if i > 0 { self.tok(i - 1) } else { "" };
                let member = matches!(prev, "." | "->" | "::" | "?.");
                let after = self.skip_angles(i + 1);
                let called = self.tok(after) == "(";
                let command = match self.d {
                    Dialect::PowerShell => text.contains('-') && !text.starts_with('-'),
                    Dialect::Shell => {
                        self.tok(i + 1) != "="
                            && (i == 0
                                || self.new_line(i)
                                || matches!(prev, ";" | "|" | "&" | "(" | "then" | "do" | "else"))
                    }
                    _ => false,
                };
                if (called || command) && !NOT_CALLS.contains(&text) {
                    let qual = if member && i >= 2 {
                        self.word(i - 2)
                    } else {
                        ""
                    };
                    let kind = if member {
                        RefKind::Method
                    } else {
                        RefKind::Call
                    };
                    self.ex.add_ref(owner, text, qual, kind);
                } else if self.d == Dialect::Ruby && member && !NOT_CALLS.contains(&text) {
                    let qual = if i >= 2 { self.word(i - 2) } else { "" };
                    self.ex.add_ref(owner, text, qual, RefKind::Method);
                } else if !member
                    && text.len() > 1
                    && text.starts_with(|c: char| c.is_ascii_uppercase())
                {
                    self.ex.add_ref(owner, text, "", RefKind::Ident);
                }
            }
        }
    }

    fn supertypes(&mut self, lo: usize, hi: usize, idx: u32) {
        let mut on = false;
        let mut i = lo;
        while i < hi {
            let t = self.tok(i);
            match t {
                ":" | "extends" | "implements" => on = true,
                "where" => break,
                "<" if self.d == Dialect::Ruby => on = true,
                "<" => {
                    i = self.skip_angles(i);
                    continue;
                }
                "(" => {
                    i = self.skip_group(i);
                    continue;
                }
                _ => {
                    let skip = ["public", "private", "protected", "virtual", "internal"];
                    if on
                        && !self.word(i).is_empty()
                        && !skip.contains(&t)
                        && !matches!(self.tok(i + 1), "." | "::")
                    {
                        self.ex.add_ref(idx, t, "", RefKind::Impl);
                    }
                }
            }
            i += 1;
        }
    }

    fn file_words(&mut self) {
        for i in 0..self.lx.toks.len() {
            let w = self.word(i);
            if w.len() >= 3 {
                self.ex.ident(0, w);
            }
        }
    }

    fn import(&mut self, path: &str) {
        if !path.is_empty() && self.ex.imports.len() < 256 {
            self.ex.imports.push(RawImport {
                s: String::new(),
                l: String::new(),
                p: path.to_string(),
                n: String::new(),
                g: true,
                x: false,
            });
        }
    }

    fn imports(&mut self) {
        let directives = self.lx.directives.clone();
        for dir in directives {
            let src = self.src;
            let text = std::str::from_utf8(&src[dir.a + 1..dir.b])
                .unwrap_or("")
                .trim_start();
            if let Some(rest) = text.strip_prefix("include") {
                let rest = rest.trim_start();
                let close = if rest.starts_with('<') { '>' } else { '"' };
                if let Some(path) = rest.get(1..).and_then(|r| r.split(close).next()) {
                    self.import(path);
                }
            } else if let Some(rest) = text.strip_prefix("define") {
                let rest = rest.trim_start();
                let name: &str = rest
                    .split(|c: char| !(c.is_ascii_alphanumeric() || c == '_'))
                    .next()
                    .unwrap_or("");
                let value = rest[name.len()..].trim();
                if !name.is_empty() && !value.is_empty() && self.ex.nodes.len() <= MAX_EXTRA_NODES {
                    self.ex.declare(Decl {
                        kind: Kind::Item,
                        name: name.to_string(),
                        qname: name.to_string(),
                        sig: collapse(&format!("#{text}"), 160),
                        doc: String::new(),
                        lines: (dir.line, dir.end_line),
                        bytes: (line_start(src, dir.a as u32) as usize, dir.b),
                        parent: 0,
                        flags: F_EXPORTED,
                        module: String::new(),
                        owner_type: String::new(),
                    });
                }
            }
        }
        if !matches!(self.d, Dialect::Java | Dialect::Kotlin) {
            return;
        }
        for i in 0..self.lx.toks.len() {
            if self.word(i) != "import" || !self.new_line(i) {
                continue;
            }
            let mut k = i + 1;
            if self.word(k) == "static" {
                k += 1;
            }
            let mut path = self.word(k).to_string();
            while self.tok(k + 1) == "." && self.line(k + 2) == self.line(i) {
                path.push('.');
                path.push_str(self.tok(k + 2));
                k += 2;
            }
            self.import(&path);
        }
    }

    fn members(&mut self, lo: usize, hi: usize, scope: &Scope) {
        if scope.depth > MAX_DEPTH / 4 {
            return;
        }
        let mut head = lo;
        let mut i = lo;
        while i < hi {
            match self.tok(i) {
                "(" | "[" => {
                    i = self.skip_group(i);
                    continue;
                }
                ";" => {
                    self.statement(head, i, scope);
                    head = i + 1;
                }
                "{" => {
                    if self.brace_init(head, i) {
                        i = self.skip_group(i);
                        continue;
                    }
                    i = self.block(head, i, scope);
                    head = i;
                    continue;
                }
                ":" if i == head + 1
                    && matches!(self.tok(head), "public" | "private" | "protected") =>
                {
                    head = i + 1;
                }
                _ => {}
            }
            i += 1;
        }
    }

    fn brace_init(&self, head: usize, open: usize) -> bool {
        if self.d != Dialect::Cpp || open == 0 {
            return false;
        }
        let mut colon_after_paren = false;
        let mut i = head;
        while i < open {
            match self.tok(i) {
                "(" => {
                    i = self.skip_group(i);
                    colon_after_paren |= self.tok(i) == ":";
                    continue;
                }
                _ => i += 1,
            }
        }
        colon_after_paren && (!self.word(open - 1).is_empty() || self.tok(open - 1) == ">")
    }

    fn head_words(&self, lo: usize, hi: usize) -> Vec<usize> {
        let mut out = Vec::new();
        let mut i = lo;
        while i < hi {
            match self.tok(i) {
                "@" if self.tok(i + 1) != "interface" => {
                    i += 2;
                    while self.tok(i) == "." {
                        i += 2;
                    }
                    if self.tok(i) == "(" {
                        i = self.skip_group(i);
                    }
                    continue;
                }
                "[" => {
                    i = self.skip_group(i);
                    continue;
                }
                "<" => {
                    i = self.skip_angles(i);
                    continue;
                }
                "(" => {
                    out.push(i);
                    i = self.skip_group(i);
                    continue;
                }
                _ => out.push(i),
            }
            i += 1;
        }
        out
    }

    fn head_start(&self, head: usize, name: usize) -> usize {
        let mut start = head;
        for k in head + 1..=name {
            if !self.new_line(k) {
                continue;
            }
            let blank = self.line(k) > self.lx.toks[k - 1].end_line + 1;
            let after_macro = self.tok(k - 1) == ")" && {
                let open = (start..k - 1).rev().find(|o| self.mate[*o] == k - 1);
                open.is_some_and(|o| !(o >= 2 && self.tok(o - 2) == "@"))
            };
            if blank || after_macro {
                start = k;
            }
        }
        start
    }

    fn callable(&self, words: &[usize], scope: &Scope) -> Option<(usize, usize, &'a str, &'a str)> {
        for (n, &p) in words.iter().enumerate() {
            if self.tok(p) != "(" || n == 0 {
                continue;
            }
            let mut name_at = words[n - 1];
            let mut name = self.word(name_at);
            if name.is_empty() && self.tok(name_at) == "(" && self.mate[name_at] == name_at + 2 {
                name_at += 1;
                name = self.word(name_at);
            }
            let operator = (words[..n].iter().rev().take(4)).find(|w| self.tok(**w) == "operator");
            if let Some(&op) = operator {
                return Some((op, p, "operator", ""));
            }
            if name.is_empty() && self.tok(p - 1) == ">" {
                let mut k = p - 1;
                while k > 0 && self.tok(k) != "<" {
                    k -= 1;
                }
                name_at = k.saturating_sub(1);
                name = self.word(name_at);
            }
            if name.is_empty() || NOT_NAMES.contains(&name) {
                continue;
            }
            let before = if name_at > 0 {
                self.tok(name_at - 1)
            } else {
                ""
            };
            let receiver = if before == "::" && name_at >= 2 {
                let mut k = name_at - 2;
                if self.tok(k) == ">" {
                    while k > 0 && self.tok(k) != "<" {
                        k -= 1;
                    }
                    k = k.saturating_sub(1);
                }
                self.word(k)
            } else {
                ""
            };
            let typed = n >= 2 || before == "~" || !receiver.is_empty() || name == scope.owner;
            if !typed {
                continue;
            }
            return Some((name_at, p, name, receiver));
        }
        None
    }

    fn exported(&self, words: &[usize], scope: &Scope) -> bool {
        let has = |w: &str| words.iter().any(|i| self.tok(*i) == w);
        match self.d {
            Dialect::C | Dialect::Cpp => !has("static"),
            Dialect::Java | Dialect::CSharp => {
                has("public") || has("protected") || (scope.in_type && !has("private"))
            }
            _ => !has("private"),
        }
    }

    fn statement(&mut self, head: usize, semi: usize, scope: &Scope) {
        if !matches!(self.d, Dialect::Java | Dialect::CSharp) || head >= semi {
            return;
        }
        let words = self.head_words(head, semi);
        if let Some(at) = words.iter().position(|i| self.tok(*i) == "record") {
            self.record(words[at] + 1, head, semi, &words, scope);
            return;
        }
        if !scope.in_type {
            return;
        }
        let arrow = words.iter().position(|i| self.tok(*i) == "=>");
        let decl = &words[..arrow.unwrap_or(words.len())];
        if decl.iter().any(|i| self.tok(*i) == "=") {
            return;
        }
        let Some((name_at, _, name, _)) = self.callable(decl, scope) else {
            return;
        };
        let found = Found {
            kind: Kind::Fn,
            name,
            first: self.head_start(head, name_at),
            last: semi,
            sig_end: arrow.map_or(semi, |a| words[a]),
            exported: self.exported(&words, scope),
            receiver: "",
        };
        if let Some(idx) = self.emit(found, scope) {
            self.body(name_at + 1, semi, idx);
        }
    }

    fn record(&mut self, at: usize, head: usize, semi: usize, words: &[usize], scope: &Scope) {
        let found = Found {
            kind: Kind::Type,
            name: self.word(at),
            first: self.head_start(head, at),
            last: semi,
            sig_end: semi,
            exported: self.exported(words, scope),
            receiver: "",
        };
        if let Some(idx) = self.emit(found, scope) {
            self.body(at + 1, semi, idx);
        }
    }

    fn block(&mut self, head: usize, open: usize, scope: &Scope) -> usize {
        let close = self.mate[open];
        let next = close + 1;
        if head >= open {
            return next;
        }
        let words = self.head_words(head, open);
        if words.iter().any(|i| self.tok(*i) == "=") {
            return next;
        }
        if words.len() == 2 && self.tok(words[0]) == "extern" {
            self.members(open + 1, close, &scope.deeper());
            return next;
        }
        if let Some(at) = words.iter().position(|i| self.tok(*i) == "namespace") {
            let name: String = words[at + 1..]
                .iter()
                .map(|i| self.tok(*i))
                .collect::<String>()
                .replace("::", ".");
            if name.is_empty() {
                self.members(open + 1, close, &scope.deeper());
                return next;
            }
            let found = Found {
                kind: Kind::Module,
                name: &name,
                first: words[0],
                last: close,
                sig_end: open,
                exported: true,
                receiver: "",
            };
            let inner = match self.emit(found, scope) {
                Some(idx) => self.inner(scope, idx, &name, Kind::Module),
                None => scope.deeper(),
            };
            self.members(open + 1, close, &inner);
            return next;
        }
        if let Some(end) = self.type_block(head, open, &words, scope) {
            return end;
        }
        let paren = words.iter().position(|i| self.tok(*i) == "(");
        if let Some((name_at, p, name, receiver)) = self.callable(&words, scope)
            && paren.is_some()
        {
            let found = Found {
                kind: Kind::Fn,
                name,
                first: self.head_start(head, name_at),
                last: close,
                sig_end: open,
                exported: self.exported(&words, scope),
                receiver,
            };
            if let Some(idx) = self.emit(found, scope) {
                self.body(p, close, idx);
            }
        }
        next
    }

    fn type_block(
        &mut self,
        head: usize,
        open: usize,
        words: &[usize],
        scope: &Scope,
    ) -> Option<usize> {
        const KINDS: [&str; 6] = ["class", "struct", "union", "enum", "interface", "record"];
        let at = words.iter().position(|i| KINDS.contains(&self.tok(*i)))?;
        let close = self.mate[open];
        let typedef = words.iter().any(|i| self.tok(*i) == "typedef");
        let record = words.iter().any(|i| self.tok(*i) == "record");
        let mut name_at = None;
        let mut stop = "";
        for &w in &words[at + 1..] {
            let t = self.tok(w);
            if KINDS.contains(&t) || matches!(t, "final" | "sealed") {
                continue;
            }
            if self.word(w).is_empty() || matches!(t, "extends" | "implements" | "where") {
                stop = t;
                break;
            }
            name_at = Some(w);
        }
        if !matches!(stop, "" | ":" | "extends" | "implements" | "where")
            && !(stop == "(" && record)
        {
            return None;
        }
        let mut last = close;
        let mut name = name_at.map_or("", |n| self.tok(n));
        if typedef {
            let mut k = close + 1;
            while k < self.lx.toks.len() && self.tok(k) != ";" {
                if !self.word(k).is_empty() && name_at.is_none() {
                    name = self.word(k);
                    name_at = Some(k);
                }
                k += 1;
            }
            last = k.min(self.lx.toks.len() - 1);
        }
        let Some(name_at) = name_at else {
            return Some(close + 1);
        };
        let first = self.head_start(head, name_at.min(open));
        let found = Found {
            kind: Kind::Type,
            name,
            first,
            last,
            sig_end: open,
            exported: self.exported(words, scope),
            receiver: "",
        };
        let is_enum = self.tok(words[at]) == "enum" && self.d != Dialect::Java;
        match self.emit(found, scope) {
            Some(idx) => {
                self.supertypes(name_at + 1, open, idx);
                if is_enum {
                    self.body(open + 1, close, idx);
                } else {
                    let inner = self.inner(scope, idx, name, Kind::Type);
                    self.members(open + 1, close, &inner);
                    for i in open + 1..close {
                        let w = self.word(i);
                        if w.len() >= 3 {
                            self.ex.ident(idx, w);
                        }
                    }
                }
            }
            None => self.members(open + 1, close, &scope.deeper()),
        }
        Some(last + 1)
    }

    fn continues(&self, k: usize) -> bool {
        let prev = self.tok(k - 1);
        let next = self.tok(k);
        matches!(
            prev,
            "," | ":"
                | "="
                | "->"
                | "("
                | "."
                | "&"
                | "|"
                | "<"
                | "+"
                | "extends"
                | "implements"
                | "where"
        ) || matches!(
            next,
            "{" | ":"
                | ","
                | "="
                | "where"
                | "throws"
                | "->"
                | "extends"
                | "implements"
                | "&"
                | "|"
                | "("
                | ")"
                | ">"
                | "."
                | "?."
                | "?"
                | "+"
        )
    }

    fn find_body(&self, from: usize, hi: usize) -> Body {
        let mut k = from;
        while k < hi {
            if k > 0 && self.new_line(k) && !self.continues(k) {
                return Body::End(k - 1);
            }
            match self.tok(k) {
                "{" => return Body::Brace(k),
                "(" | "[" => {
                    k = self.skip_group(k);
                    continue;
                }
                ";" => return Body::End(k),
                "}" => return Body::End(k - 1),
                "=" if self.d == Dialect::Kotlin => return Body::End(self.expr_end(k + 1, hi)),
                _ => k += 1,
            }
        }
        Body::End(hi.saturating_sub(1))
    }

    fn expr_end(&self, from: usize, hi: usize) -> usize {
        let mut k = from;
        while k < hi {
            if k > from && self.new_line(k) && !self.continues(k) && self.tok(k) != "else" {
                return k - 1;
            }
            match self.tok(k) {
                "{" | "(" | "[" => {
                    k = self.skip_group(k);
                    continue;
                }
                ";" => return k,
                "}" => return k - 1,
                _ => k += 1,
            }
        }
        hi.saturating_sub(1)
    }

    fn line_first(&self, mut k: usize) -> usize {
        while k > 0 && !self.new_line(k) && !matches!(self.tok(k - 1), "{" | "}" | ";") {
            k -= 1;
        }
        k
    }

    fn decl_start(&self, keyword: usize) -> usize {
        let mut k = self.line_first(keyword);
        while k > 0 {
            let p = self.line_first(k - 1);
            let annotation = matches!(self.tok(p), "@" | "[" | "#") && self.new_line(p);
            if !annotation || self.line(k) > self.lx.toks[k - 1].end_line + 1 {
                break;
            }
            k = p;
        }
        k
    }

    fn keyword_members(&mut self, lo: usize, hi: usize, scope: &Scope) {
        if scope.depth > MAX_DEPTH / 4 {
            return;
        }
        let script = matches!(
            self.d,
            Dialect::Shell | Dialect::PowerShell | Dialect::Php | Dialect::Swift | Dialect::Kotlin
        );
        let mut i = lo;
        while i < hi {
            if self.tok(i) == "{" {
                let transparent = matches!(self.d, Dialect::Shell | Dialect::PowerShell)
                    || matches!(self.word(i.wrapping_sub(1)), "object")
                    || (self.d == Dialect::Php
                        && (i.saturating_sub(12)..i).any(|k| self.word(k) == "namespace"));
                if !transparent {
                    let close = self.skip_group(i);
                    self.body(i, close, scope.parent);
                    i = close;
                    continue;
                }
            }
            if let Some(next) = self.declaration(i, hi, scope) {
                i = next.max(i + 1);
                continue;
            }
            if script {
                self.reference(i, scope.parent);
            }
            i += 1;
        }
    }

    fn declaration(&mut self, i: usize, hi: usize, scope: &Scope) -> Option<usize> {
        let w = self.word(i);
        if w.is_empty() {
            return None;
        }
        let prev = if i > 0 { self.tok(i - 1) } else { "" };
        match self.d {
            Dialect::Go => match w {
                "func" => self.go_func(i, hi, scope),
                "type" => self.go_type(i, hi, scope),
                "import" => {
                    let end = if self.tok(i + 1) == "(" {
                        self.mate[i + 1]
                    } else {
                        (i + 2).min(hi.saturating_sub(1))
                    };
                    for k in i + 1..=end {
                        if self.lx.toks.get(k).is_some_and(|t| t.t == T::Str) {
                            let path = self.tok(k).trim_matches('"');
                            self.import(path);
                        }
                    }
                    Some(end + 1)
                }
                _ => None,
            },
            Dialect::Kotlin => match w {
                "fun" if self.word(i + 1) != "interface" => {
                    let mut k = self.skip_angles(i + 1);
                    let (mut name_at, mut receiver) = (k, "");
                    while k < hi && self.tok(k) != "(" && self.line(k) == self.line(i) {
                        if self.tok(k) == "." {
                            receiver = self.word(name_at);
                        } else if !self.word(k).is_empty() {
                            name_at = k;
                        }
                        k = self.skip_angles(k).max(k + 1);
                    }
                    if self.tok(k) != "(" {
                        return None;
                    }
                    let after = self.skip_group(k);
                    self.function(i, name_at, after, hi, scope, receiver)
                }
                "class" | "interface" | "object" if !matches!(prev, "::" | ".") => {
                    self.type_decl(i, i + 1, hi, scope)
                }
                _ => None,
            },
            Dialect::Swift => match w {
                "func" => self.function(i, i + 1, i + 2, hi, scope, ""),
                "init" if prev != "." && matches!(self.tok(i + 1), "(" | "?" | "<" | "!") => {
                    self.function(i, i, i + 1, hi, scope, "")
                }
                "class" | "struct" | "enum" | "protocol" | "extension" | "actor" => {
                    if matches!(self.word(i + 1), "func" | "var" | "let" | "override" | "") {
                        None
                    } else {
                        self.type_decl(i, i + 1, hi, scope)
                    }
                }
                _ => None,
            },
            Dialect::Php => match w {
                "function" => {
                    let at = if self.tok(i + 1) == "&" { i + 2 } else { i + 1 };
                    if self.word(at).is_empty() {
                        None
                    } else {
                        self.function(i, at, at + 1, hi, scope, "")
                    }
                }
                "class" | "interface" | "trait" | "enum"
                    if !matches!(prev, "::" | "->" | "new") && !self.word(i + 1).is_empty() =>
                {
                    self.type_decl(i, i + 1, hi, scope)
                }
                _ => None,
            },
            Dialect::PowerShell => match w.to_ascii_lowercase().as_str() {
                "function" | "filter" if !self.word(i + 1).is_empty() => {
                    self.function(i, i + 1, i + 2, hi, scope, "")
                }
                "class" | "enum" if !self.word(i + 1).is_empty() && self.new_line(i) => {
                    self.type_decl(i, i + 1, hi, scope)
                }
                _ if scope.in_type && self.tok(i + 1) == "(" && prev != "$" => {
                    let after = self.skip_group(i + 1);
                    if self.tok(after) == "{" {
                        self.function(i, i, after, hi, scope, "")
                    } else {
                        None
                    }
                }
                _ => None,
            },
            Dialect::Shell => {
                if w == "function" && !self.word(i + 1).is_empty() {
                    let after = if self.tok(i + 2) == "(" {
                        self.skip_group(i + 2)
                    } else {
                        i + 2
                    };
                    self.function(i, i + 1, after, hi, scope, "")
                } else if self.tok(i + 1) == "(" && self.tok(i + 2) == ")" && self.tok(i + 3) == "{"
                {
                    self.function(i, i, i + 3, hi, scope, "")
                } else {
                    None
                }
            }
            Dialect::Proto => match w {
                "message" | "enum" | "service"
                    if !self.word(i + 1).is_empty() && self.tok(i + 2) == "{" =>
                {
                    self.type_decl(i, i + 1, hi, scope)
                }
                "rpc" if !self.word(i + 1).is_empty() => {
                    self.function(i, i + 1, i + 2, hi, scope, "")
                }
                _ => None,
            },
            Dialect::GraphQl => match w {
                "type" | "interface" | "input" | "enum" | "union" | "scalar" | "fragment"
                    if !self.word(i + 1).is_empty() =>
                {
                    self.type_decl(i, i + 1, hi, scope)
                }
                "query" | "mutation" | "subscription" if !self.word(i + 1).is_empty() => {
                    self.function(i, i + 1, i + 2, hi, scope, "")
                }
                _ => None,
            },
            _ => None,
        }
    }

    fn public(&self, first: usize, keyword: usize, name: &str) -> bool {
        let has = |w: &str| (first..keyword).any(|k| self.tok(k) == w);
        match self.d {
            Dialect::Go => name.starts_with(|c: char| c.is_uppercase()),
            Dialect::Swift => has("public") || has("open"),
            _ => !has("private"),
        }
    }

    fn function(
        &mut self,
        keyword: usize,
        name_at: usize,
        after: usize,
        hi: usize,
        scope: &Scope,
        receiver: &str,
    ) -> Option<usize> {
        let name = self.tok(name_at);
        let (body, last) = match self.find_body(after, hi) {
            Body::Brace(open) => (Some(open), self.mate[open]),
            Body::End(last) => (None, last.max(name_at)),
        };
        let first = self.decl_start(keyword);
        let found = Found {
            kind: Kind::Fn,
            name,
            first,
            last,
            sig_end: body.unwrap_or(last + 1),
            exported: self.public(first, keyword, name),
            receiver,
        };
        if let Some(idx) = self.emit(found, scope) {
            self.body(name_at + 1, last + 1, idx);
        }
        Some(last + 1)
    }

    fn type_decl(
        &mut self,
        keyword: usize,
        name_at: usize,
        hi: usize,
        scope: &Scope,
    ) -> Option<usize> {
        let name = self.word(name_at);
        if name.is_empty() {
            return None;
        }
        let after = self.skip_angles(name_at + 1);
        let (body, last) = match self.find_body(after, hi) {
            Body::Brace(open) => (Some(open), self.mate[open]),
            Body::End(last) => (None, last.max(name_at)),
        };
        let first = self.decl_start(keyword);
        let found = Found {
            kind: Kind::Type,
            name,
            first,
            last,
            sig_end: body.unwrap_or(last + 1),
            exported: self.public(first, keyword, name),
            receiver: "",
        };
        let Some(idx) = self.emit(found, scope) else {
            return Some(keyword + 1);
        };
        self.supertypes(name_at + 1, body.unwrap_or(last + 1), idx);
        match body {
            Some(open) => {
                let flat = self.d == Dialect::GraphQl || self.tok(keyword) == "enum";
                if flat {
                    self.body(open + 1, last, idx);
                } else {
                    let inner = self.inner(scope, idx, name, Kind::Type);
                    self.keyword_members(open + 1, last, &inner);
                    for k in open + 1..last {
                        let w = self.word(k);
                        if w.len() >= 3 {
                            self.ex.ident(idx, w);
                        }
                    }
                }
            }
            None => self.body(name_at + 1, last + 1, idx),
        }
        Some(last + 1)
    }

    fn go_func(&mut self, i: usize, hi: usize, scope: &Scope) -> Option<usize> {
        let mut k = i + 1;
        let mut receiver = "";
        if self.tok(k) == "(" {
            let close = self.mate[k];
            let mut j = k + 1;
            while j < close {
                if self.tok(j) == "[" {
                    break;
                }
                if !self.word(j).is_empty() {
                    receiver = self.word(j);
                }
                j += 1;
            }
            k = close + 1;
        }
        let name_at = k;
        let name = self.word(name_at);
        k += 1;
        if self.tok(k) == "[" {
            k = self.skip_group(k);
        }
        if name.is_empty() || self.tok(k) != "(" {
            return None;
        }
        k = self.skip_group(k);
        let mut open = None;
        while k < hi && !self.new_line(k) {
            match self.tok(k) {
                "{" if matches!(self.tok(k - 1), "interface" | "struct") => {
                    k = self.skip_group(k);
                }
                "{" => {
                    open = Some(k);
                    break;
                }
                "(" | "[" => k = self.skip_group(k),
                _ => k += 1,
            }
        }
        let last = open.map_or(k - 1, |o| self.mate[o]);
        let found = Found {
            kind: Kind::Fn,
            name,
            first: self.decl_start(i),
            last,
            sig_end: open.unwrap_or(last + 1),
            exported: name.starts_with(|c: char| c.is_uppercase()),
            receiver,
        };
        if let Some(idx) = self.emit(found, scope) {
            self.body(name_at + 1, last + 1, idx);
        }
        Some(last + 1)
    }

    fn go_type(&mut self, i: usize, hi: usize, scope: &Scope) -> Option<usize> {
        if self.tok(i + 1) != "(" {
            return self.go_spec(self.decl_start(i), i + 1, hi, scope);
        }
        let close = self.mate[i + 1];
        let mut k = i + 2;
        while k < close {
            if self.new_line(k) && !self.word(k).is_empty() {
                k = self.go_spec(k, k, close, scope).unwrap_or(k + 1);
            } else {
                k += 1;
            }
        }
        Some(close + 1)
    }

    fn go_spec(&mut self, first: usize, at: usize, hi: usize, scope: &Scope) -> Option<usize> {
        let name = self.word(at);
        if name.is_empty() {
            return None;
        }
        let mut k = at + 1;
        if self.tok(k) == "[" {
            k = self.skip_group(k);
        }
        if self.tok(k) == "=" {
            k += 1;
        }
        let structured = matches!(self.tok(k), "struct" | "interface") && self.tok(k + 1) == "{";
        let last = if structured {
            self.mate[k + 1]
        } else {
            while k < hi && !self.new_line(k) {
                k = if matches!(self.tok(k), "(" | "[" | "{") {
                    self.skip_group(k)
                } else {
                    k + 1
                };
            }
            k - 1
        };
        let found = Found {
            kind: Kind::Type,
            name,
            first,
            last,
            sig_end: if structured { last } else { last + 1 },
            exported: name.starts_with(|c: char| c.is_uppercase()),
            receiver: "",
        };
        if let Some(idx) = self.emit(found, scope) {
            self.body(at + 1, last + 1, idx);
        }
        Some(last + 1)
    }

    fn column(&self, i: usize) -> usize {
        let a = self.lx.toks[i].a;
        self.src[..a]
            .iter()
            .rposition(|b| *b == b'\n')
            .map_or(a, |p| a - p - 1)
    }

    fn line_last(&self, i: usize) -> usize {
        let mut k = i;
        while k + 1 < self.lx.toks.len() && !self.new_line(k + 1) {
            k += 1;
        }
        k
    }

    fn ruby(&mut self) {
        let firsts: Vec<usize> = (0..self.lx.toks.len())
            .filter(|i| self.new_line(*i))
            .collect();
        let mut stack: Vec<(usize, Scope)> = vec![(usize::MAX, Scope::default())];
        for (n, &i) in firsts.iter().enumerate() {
            while stack.len() > 1 && stack.last().is_some_and(|s| i > s.0) {
                stack.pop();
            }
            let line_end = self.line_last(i);
            let mut k = i;
            while k < line_end
                && matches!(
                    self.word(k),
                    "private" | "public" | "protected" | "module_function" | "abstract"
                )
            {
                k += 1;
            }
            let keyword = self.word(k);
            if !matches!(keyword, "def" | "class" | "module") || self.tok(k + 1) == "<<" {
                continue;
            }
            let mut name_at = k + 1;
            while matches!(self.tok(name_at + 1), "." | "::") {
                name_at += 2;
            }
            let mut name = self.tok(name_at).to_string();
            if keyword == "def"
                && self.tok(name_at + 1) == "="
                && self.lx.toks[name_at].b == self.lx.toks[name_at + 1].a
            {
                name.push('=');
            }
            if name.is_empty() {
                continue;
            }
            let params_end = if self.tok(name_at + 1) == "(" {
                self.skip_group(name_at + 1)
            } else {
                name_at + 1
            };
            let endless = keyword == "def" && !name.ends_with('=') && self.tok(params_end) == "=";
            let inline =
                (k + 1..=line_end).any(|j| self.word(j) == "end" && self.tok(j - 1) != ".");
            let last = if endless || inline {
                Some(line_end)
            } else {
                self.ruby_end(&firsts[n + 1..], self.column(i))
            };
            let Some(last) = last else { continue };
            let scope = stack.last().map(|s| s.1.clone()).unwrap_or_default();
            let kind = match keyword {
                "def" => Kind::Fn,
                "class" => Kind::Type,
                _ => Kind::Module,
            };
            let found = Found {
                kind,
                name: &name,
                first: i,
                last,
                sig_end: line_end + 1,
                exported: self.word(i) != "private",
                receiver: "",
            };
            let Some(idx) = self.emit(found, &scope) else {
                continue;
            };
            if kind == Kind::Fn {
                self.body(params_end, last + 1, idx);
            } else {
                self.supertypes(name_at + 1, line_end + 1, idx);
                let inner = self.inner(&scope, idx, &name, kind);
                stack.push((last, inner));
            }
        }
        for i in 0..self.lx.toks.len() {
            if matches!(self.word(i), "require" | "require_relative")
                && self.lx.toks.get(i + 1).is_some_and(|t| t.t == T::Str)
            {
                let path = self.tok(i + 1).trim_matches(['"', '\'']);
                self.import(path);
            }
        }
    }

    fn ruby_end(&self, later: &[usize], column: usize) -> Option<usize> {
        for &i in later {
            let c = self.column(i);
            if c < column {
                return None;
            }
            if c == column {
                match self.word(i) {
                    "end" => return Some(self.line_last(i)),
                    "def" | "class" | "module" => return None,
                    _ => {}
                }
            }
        }
        None
    }

    fn keyword(&self, i: usize, word: &str) -> bool {
        self.word(i).eq_ignore_ascii_case(word)
    }

    fn sql(&mut self) {
        let len = self.lx.toks.len();
        let mut i = 0;
        while i < len {
            if !self.keyword(i, "create") {
                i += 1;
                continue;
            }
            let mut k = i + 1;
            while [
                "or",
                "replace",
                "alter",
                "temp",
                "temporary",
                "unlogged",
                "global",
                "local",
                "unique",
                "materialized",
                "virtual",
            ]
            .iter()
            .any(|w| self.keyword(k, w))
            {
                k += 1;
            }
            let what = self.word(k).to_ascii_lowercase();
            let kind = match what.as_str() {
                "table" | "view" | "type" => Kind::Type,
                "function" | "procedure" | "proc" | "trigger" => Kind::Fn,
                "index" => Kind::Item,
                _ => {
                    i += 1;
                    continue;
                }
            };
            k += 1;
            while ["if", "not", "exists", "concurrently"]
                .iter()
                .any(|w| self.keyword(k, w))
            {
                k += 1;
            }
            while self.tok(k + 1) == "." {
                k += 2;
            }
            let name = self.word(k);
            let Some(last) = self.sql_end(i, k, kind == Kind::Fn) else {
                i = k + 1;
                continue;
            };
            let sig_end = (k + 1..=last)
                .find(|j| self.tok(*j) == "(" || self.keyword(*j, "as"))
                .map_or(k + 1, |j| {
                    if self.tok(j) == "(" && kind == Kind::Fn {
                        self.skip_group(j)
                    } else {
                        j
                    }
                });
            let found = Found {
                kind,
                name,
                first: i,
                last,
                sig_end,
                exported: true,
                receiver: "",
            };
            if let Some(idx) = self.emit(found, &Scope::default()) {
                for j in k + 1..=last {
                    let w = self.word(j);
                    self.reference(j, idx);
                    if self.lx.toks[j].t == T::Str {
                        let quoted = self.tok(j);
                        for part in quoted.split(|c: char| !(c.is_alphanumeric() || c == '_')) {
                            if part.len() >= 3 {
                                self.ex.ident(idx, part);
                            }
                        }
                    }
                    if SQL_REFS.iter().any(|r| w.eq_ignore_ascii_case(r)) {
                        let mut t = j + 1;
                        while self.tok(t + 1) == "." {
                            t += 2;
                        }
                        let target = self.word(t);
                        self.ex.add_ref(idx, target, "", RefKind::Type);
                    }
                }
            }
            i = last + 1;
        }
    }

    fn sql_end(&self, create: usize, name_at: usize, routine: bool) -> Option<usize> {
        let len = self.lx.toks.len();
        let mut depth = 0i32;
        let mut k = name_at + 1;
        while k < len {
            let t = self.tok(k);
            if t == "(" {
                k = self.skip_group(k);
                continue;
            }
            if routine && (self.keyword(k, "begin") || self.keyword(k, "case")) {
                if !(k > 0 && self.keyword(k - 1, "end")) {
                    depth += 1;
                }
            } else if routine && self.keyword(k, "end") {
                let closes_other = ["if", "loop", "while", "repeat", "for"]
                    .iter()
                    .any(|w| self.keyword(k + 1, w));
                if !closes_other {
                    depth -= 1;
                }
            } else if t == ";" && depth <= 0 {
                return Some(k);
            } else if depth <= 0
                && self.new_line(k)
                && (self.keyword(k, "go") || self.keyword(k, "create") && self.column(k) == 0)
            {
                return Some(k - 1);
            }
            k += 1;
        }
        (depth <= 0 && len > create).then(|| len - 1)
    }
}
