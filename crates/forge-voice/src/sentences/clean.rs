const FILE: char = '\u{E000}';
const LINK: char = '\u{E001}';
const CODE: char = '\u{E002}';
const DEEPEST: usize = 4;
const LONGEST_NAME: usize = 40;
const LONGEST_WORD: usize = 60;
const LONGEST_TAG: usize = 200;
const BEFORE_A_NOUN: [&str; 14] = [
    "the", "a", "an", "this", "that", "these", "those", "your", "my", "our", "its", "their",
    "each", "every",
];
const LEADING: [char; 11] = ['(', '[', '{', '"', '\'', '“', '‘', '„', '«', '<', '¿'];
const TRAILING: [char; 17] = [
    '.', ',', ';', ':', '!', '?', ')', ']', '}', '"', '\'', '”', '’', '»', '>', '…', '。',
];

pub(super) fn clean(raw: &str) -> Option<String> {
    let kept: Vec<char> = raw.trim().chars().filter_map(speakable).collect();
    let mut text = String::with_capacity(raw.len());
    if is_definition(&kept) {
        return None;
    }
    inline(task_box(&kept), 0, &mut text);
    if is_table_row(&text) {
        return None;
    }
    words(&text)
}

fn speakable(c: char) -> Option<char> {
    match c {
        '\u{200B}'..='\u{200F}'
        | '\u{2060}'
        | '\u{FEFF}'
        | '\u{AD}'
        | '\u{20E3}'
        | '\u{FE00}'..='\u{FE0F}'
        | '\u{E0000}'..='\u{E01EF}' => None,
        '\u{2190}'..='\u{21FF}'
        | '\u{2300}'..='\u{23FF}'
        | '\u{2500}'..='\u{27BF}'
        | '\u{2900}'..='\u{297F}'
        | '\u{2B00}'..='\u{2BFF}'
        | '\u{E000}'..='\u{F8FF}'
        | '\u{1F000}'..='\u{1FAFF}' => Some(' '),
        c if c.is_control() || c.is_whitespace() => Some(' '),
        c => Some(c),
    }
}

fn is_definition(text: &[char]) -> bool {
    text.first() == Some(&'[')
        && matching(text, 0, '[', ']').is_some_and(|end| text.get(end + 1) == Some(&':'))
}

fn task_box(text: &[char]) -> &[char] {
    match text {
        ['[', ' ' | 'x' | 'X', ']', ' ', rest @ ..] => rest,
        _ => text,
    }
}

fn is_table_row(text: &str) -> bool {
    text.split_whitespace().any(|word| word == "|") || text.matches('|').count() >= 2
}

fn matching(text: &[char], open: usize, left: char, right: char) -> Option<usize> {
    let mut depth = 0usize;
    for (at, c) in text.iter().enumerate().skip(open) {
        if *c == left {
            depth += 1;
        } else if *c == right {
            depth = depth.checked_sub(1)?;
            if depth == 0 {
                return Some(at);
            }
        }
    }
    None
}

fn inline(text: &[char], depth: usize, out: &mut String) {
    let mut at = 0;
    while let Some(&c) = text.get(at) {
        let next = text.get(at + 1).copied();
        at = match c {
            '\\' if next.is_some_and(|c| c.is_ascii_punctuation() && c != '\\') => at + 1,
            '`' => code(text, at, out),
            '!' if next == Some('[') => image(text, at),
            '[' if depth < DEEPEST => brackets(text, at, depth, out),
            ']' if next == Some('(') => matching(text, at + 1, '(', ')').map_or(at + 1, |e| e + 1),
            '[' | ']' => at + 1,
            '<' => angle(text, at, out),
            '&' => entity(text, at, out),
            '*' => at + 1,
            '~' if next == Some('~') => at + 2,
            _ => {
                out.push(c);
                at + 1
            }
        };
    }
}

fn code(text: &[char], at: usize, out: &mut String) -> usize {
    let run = |from: usize| text[from..].iter().take_while(|c| **c == '`').count();
    let open = run(at);
    let start = at + open;
    let mut end = start;
    while end < text.len() {
        if text[end] == '`' {
            let close = run(end);
            if close == open {
                let content: String = text[start..end].iter().collect();
                name_or_noun(content.trim(), out);
                return end + close;
            }
            end += close;
        } else {
            end += 1;
        }
    }
    start
}

fn name_or_noun(content: &str, out: &mut String) {
    if is_link(content) {
        out.push(LINK);
    } else if is_name(content) {
        out.push_str(&content.replace('_', " "));
    } else if !content.contains(' ') && content.contains(['/', '\\']) {
        out.push(FILE);
    } else if !content.is_empty() {
        out.push(CODE);
    }
}

fn is_name(content: &str) -> bool {
    content.len() <= LONGEST_NAME
        && content.starts_with(|c: char| c.is_alphanumeric())
        && content.ends_with(|c: char| c.is_alphanumeric())
        && content
            .chars()
            .all(|c| c.is_alphanumeric() || matches!(c, '-' | '_' | '.'))
        && !content.contains("..")
}

fn image(text: &[char], at: usize) -> usize {
    let Some(end) = matching(text, at + 1, '[', ']') else {
        return at + 1;
    };
    after_target(text, end)
}

fn after_target(text: &[char], end: usize) -> usize {
    let close = match text.get(end + 1) {
        Some('(') => matching(text, end + 1, '(', ')'),
        Some('[') => matching(text, end + 1, '[', ']'),
        _ => None,
    };
    close.unwrap_or(end) + 1
}

fn brackets(text: &[char], at: usize, depth: usize, out: &mut String) -> usize {
    let Some(end) = matching(text, at, '[', ']') else {
        return at + 1;
    };
    let content = &text[at + 1..end];
    let next = after_target(text, end);
    if matches!(content.first(), Some('^' | '!')) && next == end + 1 {
        return next;
    }
    let label: String = content.iter().collect();
    if is_link(label.trim()) {
        out.push(LINK);
    } else {
        inline(content, depth + 1, out);
    }
    next
}

fn angle(text: &[char], at: usize, out: &mut String) -> usize {
    let rest = &text[at + 1..];
    let end = rest.iter().take(LONGEST_TAG).position(|c| *c == '>');
    let tag = rest
        .first()
        .is_some_and(|c| c.is_ascii_alphabetic() || matches!(c, '/' | '!'));
    match end {
        Some(end) if tag => {
            let content: String = rest[..end].iter().collect();
            if is_link(&content) || content.contains('@') && !content.contains(' ') {
                out.push(LINK);
            }
            at + end + 2
        }
        _ => {
            out.push('<');
            at + 1
        }
    }
}

fn entity(text: &[char], at: usize, out: &mut String) -> usize {
    const KNOWN: [(&str, char); 7] = [
        ("&amp;", '&'),
        ("&lt;", '<'),
        ("&gt;", '>'),
        ("&quot;", '"'),
        ("&#39;", '\''),
        ("&apos;", '\''),
        ("&nbsp;", ' '),
    ];
    for (name, c) in KNOWN {
        if text[at..].iter().copied().take(name.len()).eq(name.chars()) {
            out.push(c);
            return at + name.len();
        }
    }
    out.push('&');
    at + 1
}

fn is_link(word: &str) -> bool {
    if word.contains(' ') {
        return false;
    }
    let lower = word.to_lowercase();
    if lower.contains("://") || lower.starts_with("www.") || lower.starts_with("mailto:") {
        return true;
    }
    let host = lower.split('/').next().unwrap_or_default();
    host.len() < lower.len()
        && host.rsplit_once('.').is_some_and(|(name, end)| {
            !name.is_empty()
                && !name.starts_with('.')
                && end.len() >= 2
                && end.chars().all(|c| c.is_ascii_alphabetic())
        })
}

fn is_path(word: &str) -> bool {
    if word.contains('\\') {
        return true;
    }
    if ["./", "../", "~/"]
        .iter()
        .any(|start| word.starts_with(start))
    {
        return true;
    }
    let slashes = word.matches('/').count();
    let last = word.rsplit('/').next().unwrap_or_default();
    let has_letter = word.chars().any(char::is_alphabetic);
    has_letter && (slashes >= 2 || slashes == 1 && (last.contains(['.', '_'])))
}

struct Word {
    lead: String,
    noun: Option<char>,
    core: String,
    trail: String,
}

fn word(text: &str) -> Word {
    let is_noun = |c: char| matches!(c, FILE | LINK | CODE);
    if let (Some(first), Some(last)) = (text.find(is_noun), text.rfind(is_noun)) {
        let after = last + FILE.len_utf8();
        return Word {
            lead: text[..first].trim_matches('_').to_owned(),
            noun: text[first..].chars().next(),
            core: String::new(),
            trail: text[after..].trim_matches('_').to_owned(),
        };
    }
    let body = text.trim_start_matches(LEADING);
    let lead = &text[..text.len() - body.len()];
    let core = body.trim_end_matches(TRAILING);
    let trail = &body[core.len()..];
    let noun = if is_link(core) {
        Some(LINK)
    } else if is_path(core) {
        Some(FILE)
    } else {
        None
    };
    let core = if core.contains('_') {
        core.trim_matches('_').replace('_', " ")
    } else {
        core.to_owned()
    };
    Word {
        lead: lead.to_owned(),
        noun,
        core,
        trail: trail.trim_matches('_').to_owned(),
    }
}

fn words(text: &str) -> Option<String> {
    let all: Vec<Word> = text.split_whitespace().map(word).collect();
    if !all
        .iter()
        .any(|w| w.noun.is_none() && w.core.contains(char::is_alphanumeric))
    {
        return None;
    }
    let mut out = String::new();
    let mut add = |piece: &str| {
        let hugs = piece
            .chars()
            .all(|c| TRAILING.contains(&c) && !matches!(c, '"' | '\''));
        if hugs && (out.is_empty() || out.ends_with(['.', ',', ';', ':', '!', '?'])) {
            return;
        }
        if !out.is_empty() && !hugs {
            out.push(' ');
        }
        out.push_str(piece);
    };
    for (at, word) in all.iter().enumerate() {
        let Some(noun) = word.noun else {
            if word.core.chars().count() <= LONGEST_WORD {
                add(&format!("{}{}{}", word.lead, word.core, word.trail));
            }
            continue;
        };
        if word.lead == "(" && word.trail.starts_with(')') {
            add(&word.trail[1..]);
            continue;
        }
        let owned = at > 0
            && all[at - 1].noun.is_none()
            && BEFORE_A_NOUN.contains(&all[at - 1].core.to_lowercase().as_str());
        let described = all
            .get(at + 1)
            .is_some_and(|w| w.lead.is_empty() && w.core.starts_with(char::is_alphabetic));
        let said = match (noun, owned) {
            _ if owned && described && word.trail.is_empty() => continue,
            (FILE, true) => "file",
            (FILE, false) => "a file",
            (LINK, true) => "link",
            (LINK, false) => "a link",
            (_, true) => "code",
            (_, false) => "some code",
        };
        add(&format!("{}{said}{}", word.lead, word.trail));
    }
    let out = out.trim().to_owned();
    out.contains(char::is_alphanumeric).then_some(out)
}
