//! Transcript highlighting adapter. The implementation lives in `crate::syntax`;
//! fenced blocks keep their smaller line cap while the editor can use larger budgets.

pub use crate::syntax::{HighlightSpan, HighlightedCode, HighlightedLine, SyntaxToken};

const MAX_HIGHLIGHT_LINES: usize = 2000;

pub fn highlight(language: &str, src: &str) -> HighlightedCode {
    crate::syntax::highlight_source(language, src, Some(MAX_HIGHLIGHT_LINES))
}
