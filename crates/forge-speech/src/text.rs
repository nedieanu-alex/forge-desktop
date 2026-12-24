const ENDS: [char; 3] = ['.', '!', '?'];
const PAUSES: [char; 3] = [',', ';', ':'];

pub fn pieces(text: &str, most: usize, tokens: impl Fn(&str) -> usize) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    for sentence in split(&tidy(text), &ENDS) {
        if tokens(sentence) <= most {
            join(&mut out, sentence, most, &tokens);
            continue;
        }
        out.push(String::new());
        for clause in split(sentence, &PAUSES) {
            if tokens(clause) <= most {
                join(&mut out, clause, most, &tokens);
                continue;
            }
            out.push(String::new());
            for word in clause.split(' ') {
                join(&mut out, word, most, &tokens);
            }
        }
    }
    out.iter().filter_map(|piece| finished(piece)).collect()
}

fn join(out: &mut Vec<String>, part: &str, most: usize, tokens: &impl Fn(&str) -> usize) {
    if let Some(last) = out.last_mut() {
        let longer = format!("{last} {part}");
        if tokens(&longer) <= most {
            *last = longer.trim_start().to_owned();
            return;
        }
    }
    out.push(part.to_owned());
}

fn tidy(text: &str) -> String {
    let straight: String = text
        .chars()
        .map(|c| match c {
            '\u{2018}' | '\u{2019}' => '\'',
            '\u{201c}' | '\u{201d}' => '"',
            c if c.is_control() => ' ',
            c => c,
        })
        .collect();
    straight.split_whitespace().collect::<Vec<_>>().join(" ")
}

fn split<'a>(text: &'a str, marks: &[char]) -> Vec<&'a str> {
    let mut out = Vec::new();
    let mut from = 0;
    for (at, _) in text.match_indices(' ') {
        let before = text[from..at].trim_end_matches(['"', '\'', ')', ']']);
        if before.ends_with(marks) {
            out.push(&text[from..at]);
            from = at + 1;
        }
    }
    out.push(&text[from..]);
    out
}

fn finished(piece: &str) -> Option<String> {
    let first = piece.find(char::is_alphanumeric)?;
    let (before, rest) = piece.split_at(first);
    let mut letters = rest.chars();
    let mut out = before.to_owned();
    out.extend(letters.next()?.to_uppercase());
    out.push_str(letters.as_str());
    let kept = out
        .trim_end_matches([',', ';', ':', '-', '\u{2013}', '\u{2014}', ' '])
        .len();
    out.truncate(kept);
    let spoken = out.trim_end_matches(['"', '\'', ')', ']']);
    if !spoken.ends_with(ENDS) && !spoken.ends_with('\u{2026}') {
        out.push('.');
    }
    Some(out)
}
