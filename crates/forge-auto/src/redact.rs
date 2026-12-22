use forge_core::surface::plugins::redact_secrets;

pub const MASK: &str = "[redacted]";
const LINE_MIN: usize = 8;

#[derive(Clone, Default)]
pub struct Redactor {
    values: Vec<String>,
}

impl std::fmt::Debug for Redactor {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "Redactor({} values)", self.values.len())
    }
}

impl Redactor {
    pub fn new(values: &[&str]) -> Self {
        let mut redactor = Redactor::default();
        for value in values {
            redactor.add(value);
        }
        redactor
    }

    pub fn add(&mut self, value: &str) {
        if value.is_empty() || self.values.iter().any(|known| known == value) {
            return;
        }
        self.values.push(value.to_owned());
        if value.contains('\n') {
            for line in value.lines().map(|line| line.trim_end_matches('\r')) {
                if line.trim().len() >= LINE_MIN && !self.values.iter().any(|known| known == line) {
                    self.values.push(line.to_owned());
                }
            }
        }
        self.values
            .sort_by_key(|value| std::cmp::Reverse(value.len()));
    }

    pub fn merge(&mut self, other: &Redactor) {
        for value in &other.values {
            self.add(value);
        }
    }

    pub fn longest(&self) -> usize {
        self.values.first().map_or(0, String::len)
    }

    pub fn apply(&self, text: &str) -> String {
        let exact = self.values.iter().fold(text.to_owned(), |text, value| {
            text.replace(value.as_str(), MASK)
        });
        redact_secrets(&exact)
    }
}

pub fn cap_tail(text: &str, max: usize) -> &str {
    if text.len() <= max {
        return text;
    }
    let mut start = text.len() - max;
    while !text.is_char_boundary(start) {
        start += 1;
    }
    &text[start..]
}

pub fn cap_head(text: &str, max: usize) -> &str {
    if text.len() <= max {
        return text;
    }
    let mut end = max;
    while !text.is_char_boundary(end) {
        end -= 1;
    }
    &text[..end]
}
