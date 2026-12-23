pub const DEFAULT_SESSION_TITLE: &str = "New session";

const MAX_WORDS: usize = 5;
const MAX_CHARS: usize = 40;

const FILLER: &[&[&str]] = &[
    &["i", "would", "like", "you", "to"],
    &["i'd", "like", "you", "to"],
    &["i", "want", "you", "to"],
    &["i", "need", "you", "to"],
    &["i", "would", "like", "to"],
    &["i'd", "like", "to"],
    &["i", "want", "to"],
    &["i", "need", "to"],
    &["go", "ahead", "and"],
    &["can", "you"],
    &["could", "you"],
    &["would", "you"],
    &["will", "you"],
    &["help", "me", "to"],
    &["help", "me"],
    &["te", "rog"],
    &["hey"],
    &["hi"],
    &["hello"],
    &["salut"],
    &["hei"],
    &["ok"],
    &["okay"],
    &["please"],
    &["pls"],
    &["kindly"],
    &["just"],
    &["also"],
    &["so"],
    &["let's"],
    &["lets"],
];

const EDGE_PUNCT: &[char] = &[
    '"', '\'', '\u{201c}', '\u{201d}', '\u{2018}', '\u{2019}', '(', ')', '[', ']', '{', '}', '<',
    '>', ',', ';', ':', '*', '_', '#', '`',
];

pub fn title_from_prompt(prompt: &str) -> Option<String> {
    for sentence in sentences(without_sender(prompt)) {
        let words = strip_filler(&sentence);
        if words.is_empty() {
            continue;
        }
        let title = fit(&words);
        if !title.is_empty() {
            return Some(capitalise(&title));
        }
    }
    None
}

const SENDERS: [&str; 3] = [
    "[from session #",
    "[task from session #",
    "[hand-off from session #",
];

fn without_sender(prompt: &str) -> &str {
    let mut rest = prompt.trim_start();
    while let Some((id, text)) = SENDERS
        .iter()
        .find_map(|sender| rest.strip_prefix(sender)?.split_once(']'))
        && !id.is_empty()
        && id.bytes().all(|byte| byte.is_ascii_digit())
    {
        rest = text.trim_start();
    }
    rest
}

fn sentences(prompt: &str) -> Vec<Vec<String>> {
    let mut out = Vec::new();
    let mut in_fence = false;
    for line in prompt.lines() {
        if line.trim_start().starts_with("```") {
            in_fence = !in_fence;
            continue;
        }
        if in_fence {
            continue;
        }
        let mut current: Vec<String> = Vec::new();
        for (index, raw) in line.split_whitespace().enumerate() {
            if index == 0 && is_slash_command(raw) {
                continue;
            }
            if is_noise(raw) {
                continue;
            }
            let ends = raw.ends_with(['.', '?', '!', '\u{3002}']);
            let word = raw
                .trim_matches(EDGE_PUNCT)
                .trim_end_matches(['.', '?', '!', '\u{3002}'])
                .trim_matches(EDGE_PUNCT);
            if word.chars().any(char::is_alphanumeric) {
                current.push(word.to_owned());
            }
            if ends && !current.is_empty() {
                out.push(std::mem::take(&mut current));
            }
        }
        if !current.is_empty() {
            out.push(current);
        }
    }
    out
}

fn is_slash_command(token: &str) -> bool {
    token.len() > 1
        && token.starts_with('/')
        && !token[1..].contains(['/', '\\'])
        && token[1..].chars().next().is_some_and(char::is_alphabetic)
}

fn is_noise(token: &str) -> bool {
    let lower = token.to_lowercase();
    token.starts_with('@')
        || lower.contains("://")
        || lower.starts_with("www.")
        || token.contains(['/', '\\'])
        || is_drive_path(token)
}

fn is_drive_path(token: &str) -> bool {
    let mut chars = token.chars();
    chars.next().is_some_and(|c| c.is_ascii_alphabetic())
        && chars.next() == Some(':')
        && token.len() > 2
}

fn strip_filler(words: &[String]) -> Vec<String> {
    let lowered: Vec<String> = words.iter().map(|w| w.to_lowercase()).collect();
    let mut skip = 0;
    'again: loop {
        for phrase in FILLER {
            let end = skip + phrase.len();
            if end <= lowered.len()
                && lowered[skip..end]
                    .iter()
                    .zip(phrase.iter())
                    .all(|(have, want)| have == want)
            {
                skip = end;
                continue 'again;
            }
        }
        break;
    }
    words[skip..].to_vec()
}

fn fit(words: &[String]) -> String {
    let mut kept: Vec<&str> = Vec::new();
    let mut chars = 0;
    for word in words.iter().take(MAX_WORDS) {
        let extra = usize::from(!kept.is_empty());
        if chars + extra + word.chars().count() > MAX_CHARS {
            break;
        }
        chars += extra + word.chars().count();
        kept.push(word);
    }
    while kept.len() > 1 && kept.last().is_some_and(|word| is_joining(word)) {
        kept.pop();
    }
    let mut title = kept.join(" ");
    if title.is_empty()
        && let Some(first) = words.first()
    {
        title = first.chars().take(MAX_CHARS).collect();
    }
    title
        .trim_end_matches(|c: char| !c.is_alphanumeric())
        .to_owned()
}

const JOINING: &[&str] = &[
    "a", "an", "and", "as", "at", "but", "by", "for", "from", "in", "into", "of", "on", "or",
    "the", "then", "to", "with", "al", "ale", "ca", "cu", "că", "de", "din", "în", "la", "pe",
    "pentru", "sau", "și", "şi",
];

fn is_joining(word: &str) -> bool {
    let lower = word.to_lowercase();
    JOINING.contains(&lower.as_str())
}

fn capitalise(title: &str) -> String {
    let mut chars = title.chars();
    match chars.next() {
        Some(first) => first.to_uppercase().chain(chars).collect(),
        None => String::new(),
    }
}
