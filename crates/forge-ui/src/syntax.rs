//! Shared tree-sitter syntax highlighting.
//!
//! The output is semantic spans, not colours. Rendering maps the small token set onto
//! the active theme so themes can change at runtime and tests can assert behaviour.

use std::collections::HashMap;
use std::sync::{Arc, LazyLock, Mutex};

use tree_sitter_highlight::{HighlightConfiguration, HighlightEvent, Highlighter};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum SyntaxToken {
    Keyword,
    String,
    Function,
    Comment,
    Number,
    Text,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HighlightSpan {
    pub start: usize,
    pub end: usize,
    pub token: SyntaxToken,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HighlightedLine {
    pub spans: Vec<HighlightSpan>,
}

/// Highlighted code, or plain monospaced code when highlighting is unavailable.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HighlightedCode {
    pub lines: Vec<HighlightedLine>,
    pub plain: bool,
}

const NAMES: [&str; 12] = [
    "attribute",
    "comment",
    "constant",
    "function",
    "keyword",
    "number",
    "operator",
    "property",
    "string",
    "tag",
    "type",
    "variable",
];

struct LanguageSpec {
    language: tree_sitter::Language,
    name: &'static str,
    highlights: &'static str,
    injections: &'static str,
    locals: &'static str,
}

fn spec_for(language: &str) -> Option<LanguageSpec> {
    match language.to_ascii_lowercase().as_str() {
        "rust" | "rs" => Some(LanguageSpec {
            language: tree_sitter_rust::LANGUAGE.into(),
            name: "rust",
            highlights: tree_sitter_rust::HIGHLIGHTS_QUERY,
            injections: tree_sitter_rust::INJECTIONS_QUERY,
            locals: "",
        }),
        "javascript" | "js" | "jsx" => Some(LanguageSpec {
            language: tree_sitter_javascript::LANGUAGE.into(),
            name: "javascript",
            highlights: tree_sitter_javascript::HIGHLIGHT_QUERY,
            injections: tree_sitter_javascript::INJECTIONS_QUERY,
            locals: tree_sitter_javascript::LOCALS_QUERY,
        }),
        "typescript" | "ts" => Some(LanguageSpec {
            language: tree_sitter_typescript::LANGUAGE_TYPESCRIPT.into(),
            name: "typescript",
            highlights: tree_sitter_typescript::HIGHLIGHTS_QUERY,
            injections: "",
            locals: tree_sitter_typescript::LOCALS_QUERY,
        }),
        "tsx" => Some(LanguageSpec {
            language: tree_sitter_typescript::LANGUAGE_TSX.into(),
            name: "tsx",
            highlights: tree_sitter_typescript::HIGHLIGHTS_QUERY,
            injections: "",
            locals: tree_sitter_typescript::LOCALS_QUERY,
        }),
        "json" => Some(LanguageSpec {
            language: tree_sitter_json::LANGUAGE.into(),
            name: "json",
            highlights: tree_sitter_json::HIGHLIGHTS_QUERY,
            injections: "",
            locals: "",
        }),
        "python" | "py" => Some(LanguageSpec {
            language: tree_sitter_python::LANGUAGE.into(),
            name: "python",
            highlights: tree_sitter_python::HIGHLIGHTS_QUERY,
            injections: "",
            locals: "",
        }),
        "bash" | "sh" | "shell" => Some(LanguageSpec {
            language: tree_sitter_bash::LANGUAGE.into(),
            name: "bash",
            highlights: tree_sitter_bash::HIGHLIGHT_QUERY,
            injections: "",
            locals: "",
        }),
        "html" | "xml" => Some(LanguageSpec {
            language: tree_sitter_html::LANGUAGE.into(),
            name: "html",
            highlights: tree_sitter_html::HIGHLIGHTS_QUERY,
            injections: tree_sitter_html::INJECTIONS_QUERY,
            locals: "",
        }),
        "css" => Some(LanguageSpec {
            language: tree_sitter_css::LANGUAGE.into(),
            name: "css",
            highlights: tree_sitter_css::HIGHLIGHTS_QUERY,
            injections: "",
            locals: "",
        }),
        _ => None,
    }
}

static CONFIGS: LazyLock<Mutex<HashMap<&'static str, Arc<HighlightConfiguration>>>> =
    LazyLock::new(|| Mutex::new(HashMap::new()));

fn config_for(language: &str) -> Option<Arc<HighlightConfiguration>> {
    let spec = spec_for(language)?;
    let mut configs = CONFIGS.lock().ok()?;
    if let Some(config) = configs.get(spec.name) {
        return Some(Arc::clone(config));
    }
    let mut config = HighlightConfiguration::new(
        spec.language,
        spec.name,
        spec.highlights,
        spec.injections,
        spec.locals,
    )
    .ok()?;
    config.configure(&NAMES);
    let config = Arc::new(config);
    configs.insert(spec.name, Arc::clone(&config));
    Some(config)
}

fn token_for(index: usize) -> SyntaxToken {
    match NAMES.get(index).copied().unwrap_or("text") {
        "keyword" | "operator" => SyntaxToken::Keyword,
        "string" => SyntaxToken::String,
        "function" | "property" | "attribute" | "tag" => SyntaxToken::Function,
        "comment" => SyntaxToken::Comment,
        "number" | "constant" => SyntaxToken::Number,
        _ => SyntaxToken::Text,
    }
}

pub fn language_for_path(path: &std::path::Path) -> Option<&'static str> {
    let name = path.file_name()?.to_str()?.to_ascii_lowercase();
    if matches!(name.as_str(), "bashrc" | ".bashrc" | "zshrc" | ".zshrc") {
        return Some("bash");
    }
    match path.extension()?.to_str()?.to_ascii_lowercase().as_str() {
        "rs" => Some("rust"),
        "js" | "mjs" | "cjs" | "jsx" => Some("javascript"),
        "ts" | "mts" | "cts" => Some("typescript"),
        "tsx" => Some("tsx"),
        "json" => Some("json"),
        "py" => Some("python"),
        "sh" | "bash" => Some("bash"),
        "html" | "htm" | "xml" => Some("html"),
        "css" => Some("css"),
        _ => None,
    }
}

pub fn comment_tokens_for_path(path: &std::path::Path) -> Option<(&'static str, &'static str)> {
    let name = path.file_name()?.to_str()?.to_ascii_lowercase();
    if matches!(name.as_str(), "bashrc" | ".bashrc" | "zshrc" | ".zshrc") {
        return Some(("#", ""));
    }
    match path.extension()?.to_str()?.to_ascii_lowercase().as_str() {
        "rs" | "js" | "mjs" | "cjs" | "jsx" | "ts" | "mts" | "cts" | "tsx" | "go" | "java"
        | "c" | "h" | "cc" | "cpp" | "hpp" | "cs" | "swift" | "kt" | "scss" => Some(("//", "")),
        "py" | "sh" | "bash" | "toml" | "yaml" | "yml" | "rb" | "ps1" => Some(("#", "")),
        "sql" | "lua" => Some(("--", "")),
        "html" | "htm" | "xml" | "md" => Some(("<!--", "-->")),
        "css" => Some(("/*", "*/")),
        _ => None,
    }
}

fn plain(src: &str) -> HighlightedCode {
    HighlightedCode {
        lines: src
            .lines()
            .map(|line| HighlightedLine {
                spans: vec![HighlightSpan {
                    start: 0,
                    end: line.len(),
                    token: SyntaxToken::Text,
                }],
            })
            .collect(),
        plain: true,
    }
}

struct LineBounds {
    start: usize,
    content_end: usize,
}

fn line_bounds(source: &str) -> Vec<LineBounds> {
    let mut start = 0usize;
    source
        .split_inclusive('\n')
        .map(|line| {
            let end = start + line.len();
            let bounds = LineBounds {
                start,
                content_end: end - usize::from(line.ends_with('\n')),
            };
            start = end;
            bounds
        })
        .collect()
}

fn push_span(
    lines: &mut [HighlightedLine],
    bounds: &[LineBounds],
    start: usize,
    end: usize,
    token: SyntaxToken,
) {
    if start >= end {
        return;
    }
    let first = bounds.partition_point(|line| line.content_end <= start);
    for (line_index, line) in bounds.iter().enumerate().skip(first) {
        if line.start >= end {
            break;
        }
        let span_start = start.max(line.start);
        let span_end = end.min(line.content_end);
        if span_start < span_end && line_index < lines.len() {
            let local_start = span_start - line.start;
            let local_end = span_end - line.start;
            if let Some(last) = lines[line_index].spans.last_mut()
                && last.token == token
                && last.end == local_start
            {
                last.end = local_end;
            } else {
                lines[line_index].spans.push(HighlightSpan {
                    start: local_start,
                    end: local_end,
                    token,
                });
            }
        }
    }
}

/// Highlight `src` as `language`. Unknown languages, invalid grammars and sources
/// over `max_lines` deliberately fall back to plain monospaced text.
pub fn highlight_source(language: &str, src: &str, max_lines: Option<usize>) -> HighlightedCode {
    if max_lines.is_some_and(|max| src.lines().count() > max) {
        return plain(src);
    }
    let Some(config) = config_for(language) else {
        return plain(src);
    };
    let mut highlighter = Highlighter::new();
    let Ok(events) = highlighter.highlight(&config, src.as_bytes(), None, None, |_| None) else {
        return plain(src);
    };

    let mut lines: Vec<HighlightedLine> = src
        .lines()
        .map(|_| HighlightedLine { spans: Vec::new() })
        .collect();
    let bounds = line_bounds(src);
    let mut stack = Vec::new();
    let mut saw_highlight = false;
    for event in events {
        match event {
            Ok(HighlightEvent::HighlightStart(highlight)) => {
                stack.push(token_for(highlight.0));
                saw_highlight = true;
            }
            Ok(HighlightEvent::HighlightEnd) => {
                stack.pop();
            }
            Ok(HighlightEvent::Source { start, end }) => {
                let token = stack.last().copied().unwrap_or(SyntaxToken::Text);
                push_span(&mut lines, &bounds, start, end, token);
            }
            Err(_) => return plain(src),
        }
    }
    if !saw_highlight {
        return plain(src);
    }
    for (line, line_source) in lines.iter_mut().zip(src.lines()) {
        if line.spans.is_empty() && !line_source.is_empty() {
            line.spans.push(HighlightSpan {
                start: 0,
                end: line_source.len(),
                token: SyntaxToken::Text,
            });
        }
    }
    HighlightedCode {
        lines,
        plain: false,
    }
}
