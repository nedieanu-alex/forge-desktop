#[derive(Clone, Copy, PartialEq, Eq)]
enum Mode {
    Text,
    Esc,
    Csi,
    Str,
    StrEsc,
    Skip,
}

pub fn plain_lines(bytes: &[u8]) -> Vec<String> {
    let text = String::from_utf8_lossy(bytes);
    let mut lines = Vec::new();
    let mut line = String::new();
    let mut returned = false;
    let mut mode = Mode::Text;
    for c in text.chars() {
        let mut current = Some(c);
        while let Some(c) = current.take() {
            match mode {
                Mode::Text => match c {
                    '\u{1b}' => mode = Mode::Esc,
                    '\u{9b}' => mode = Mode::Csi,
                    '\n' => {
                        lines.push(line.trim_end().to_owned());
                        line.clear();
                        returned = false;
                    }
                    '\r' => returned = true,
                    '\u{8}' => {
                        line.pop();
                    }
                    c if c == '\t' || !c.is_control() => {
                        if returned {
                            line.clear();
                            returned = false;
                        }
                        line.push(if c == '\t' { ' ' } else { c });
                    }
                    _ => {}
                },
                Mode::Esc => {
                    mode = match c {
                        '[' => Mode::Csi,
                        ']' | 'P' | 'X' | '^' | '_' => Mode::Str,
                        ' '..='/' => Mode::Skip,
                        _ => Mode::Text,
                    };
                }
                Mode::Skip => mode = Mode::Text,
                Mode::Csi => {
                    if ('@'..='~').contains(&c) {
                        mode = Mode::Text;
                    }
                }
                Mode::Str => match c {
                    '\u{7}' | '\u{9c}' => mode = Mode::Text,
                    '\u{1b}' => mode = Mode::StrEsc,
                    _ => {}
                },
                Mode::StrEsc => {
                    if c == '\\' {
                        mode = Mode::Text;
                    } else {
                        mode = Mode::Esc;
                        current = Some(c);
                    }
                }
            }
        }
    }
    if !line.trim().is_empty() {
        lines.push(line.trim_end().to_owned());
    }
    lines
}
