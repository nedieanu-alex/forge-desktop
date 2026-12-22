#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Step {
    pub board: Option<String>,
    pub label: String,
}

const LABEL_MAX: usize = 56;

fn slashes(text: &str) -> String {
    text.replace("\\\\", "/").replace('\\', "/")
}

fn quoted_after<'a>(text: &'a str, key: &str) -> Option<&'a str> {
    let rest = text[text.find(key)? + key.len()..].trim_start();
    let rest = rest.strip_prefix(':')?.trim_start().strip_prefix('"')?;
    Some(&rest[..rest.find('"')?])
}

fn short_tool(name: &str) -> &str {
    name.rsplit("__").next().unwrap_or(name)
}

fn clip(text: String) -> String {
    if text.chars().count() <= LABEL_MAX {
        return text;
    }
    let mut cut: String = text.chars().take(LABEL_MAX - 1).collect();
    cut.push('\u{2026}');
    cut
}

fn catalogue_action(text: &str) -> Option<&str> {
    let start = text.find("artifact.")?;
    let rest = &text[start..];
    let end = rest
        .find(|ch: char| !(ch.is_ascii_alphanumeric() || ch == '.' || ch == '_'))
        .unwrap_or(rest.len());
    Some(&rest[..end]).filter(|action| action.len() > "artifact.".len())
}

pub fn step_of(name: &str, summary: &str, canvas: &str) -> Option<Step> {
    let flat = slashes(summary);
    let folder = format!("canvases/{canvas}/");
    if let Some(at) = flat.find(&folder) {
        let rest = &flat[at + folder.len()..];
        let file: String = rest
            .chars()
            .take_while(|ch| !matches!(ch, '"' | '\'' | ' ' | ',' | '}'))
            .collect();
        let board = file
            .strip_prefix("boards/")
            .and_then(|name| name.strip_suffix(".html"))
            .map(str::to_owned);
        return Some(Step {
            board,
            label: clip(format!("{} {file}", short_tool(name))),
        });
    }
    let action = catalogue_action(&flat)?;
    Some(Step {
        board: quoted_after(&flat, "\"board\"").map(str::to_owned),
        label: clip(action.to_owned()),
    })
}
