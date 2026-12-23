#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Kind {
    Blank,
    Fence(char, usize),
    Html,
    Silent,
    Item(usize),
    Text { from: usize, indented: bool },
}

fn is_gap(c: Option<char>) -> bool {
    c.is_some_and(char::is_whitespace)
}

pub(super) fn closes_fence(line: &str, mark: char, length: usize) -> bool {
    let line = line.trim_start_matches([' ', '\t', '>']).trim_end();
    line.chars().count() >= length && line.chars().all(|c| c == mark)
}

pub(super) fn classify(line: &str, complete: bool, between_blocks: bool) -> Option<Kind> {
    let mut from = 0;
    let (body, indent) = loop {
        let rest = &line[from..];
        let body = rest.trim_start();
        if body.is_empty() {
            return complete.then_some(Kind::Blank);
        }
        let space = &rest[..rest.len() - body.len()];
        let indent: usize = space.chars().map(|c| if c == '\t' { 4 } else { 1 }).sum();
        from += space.len();
        if !body.starts_with('>') {
            break (body, indent);
        }
        from += 1;
    };
    if indent >= 4 && between_blocks {
        return Some(Kind::Silent);
    }
    let text = Kind::Text {
        from,
        indented: indent >= 2,
    };
    let first = body.chars().next()?;
    let run = body.chars().take_while(|c| *c == first).count();
    let after = body.chars().nth(run);
    if after.is_none() && !complete && "`~#-*+=_<:|".contains(first) && first != '|' {
        return None;
    }
    Some(match first {
        '`' | '~' if run >= 3 => Kind::Fence(first, run),
        '#' if run <= 6 && (after.is_none() || is_gap(after)) => Kind::Silent,
        '|' => Kind::Silent,
        '-' | '*' | '+' if run == 1 && is_gap(after) => Kind::Item(from + 2),
        '-' | '*' | '_' if run >= 3 && (after.is_none() || is_gap(after)) => Kind::Silent,
        '-' if run >= 2 && matches!(after, Some('|' | ':')) => Kind::Silent,
        '-' | '=' | '*' | '+' if after.is_none() => Kind::Silent,
        ':' if after == Some('-') => Kind::Silent,
        '<' => return html(body, complete, text),
        _ if first.is_ascii_digit() => return numbered(body, complete, from, text),
        _ => text,
    })
}

fn html(body: &str, complete: bool, text: Kind) -> Option<Kind> {
    let inside = body[1..].trim_start_matches('/');
    if inside.starts_with('!') {
        return Some(Kind::Html);
    }
    match inside.find(|c: char| !c.is_ascii_alphanumeric() && c != '-' && c != '+') {
        None if !complete => None,
        Some(0) => Some(text),
        Some(end) if inside[end..].starts_with([':', '@', '.']) => Some(text),
        _ if inside.starts_with(|c: char| c.is_ascii_alphabetic()) => Some(Kind::Html),
        _ => Some(text),
    }
}

fn numbered(body: &str, complete: bool, from: usize, text: Kind) -> Option<Kind> {
    let digits = body.chars().take_while(char::is_ascii_digit).count();
    let mut rest = body[digits..].chars();
    match (rest.next(), rest.next()) {
        (None, _) | (Some('.' | ')'), None) if !complete => None,
        (Some('.' | ')'), Some(gap)) if gap.is_whitespace() && digits <= 3 => {
            Some(Kind::Item(from + digits + 2))
        }
        _ => Some(text),
    }
}
