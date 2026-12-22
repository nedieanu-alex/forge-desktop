use std::path::PathBuf;

use sha2::{Digest, Sha256};

pub mod blocks;
pub mod doc;
pub mod export;
pub mod format;
pub mod guide;
pub mod ids;
pub mod patch;
pub mod scan;
pub mod tree;

pub use ids::{CanvasPaths, PathError};

pub const INDEX_MAX_BYTES: u64 = 256 * 1024;
pub const BOARD_MAX_BYTES: u64 = 256 * 1024;
pub const BOARDS_MAX: usize = 64;
pub const ELEMENTS_MAX: usize = 5_000;
pub const COMMENTS_MAX: usize = 500;
pub const WIDTH_MIN: u16 = 320;
pub const WIDTH_MAX: u16 = 3_840;

#[derive(Debug, thiserror::Error)]
pub enum CanvasError {
    #[error("{0} is not built yet")]
    NotBuilt(&'static str),
    #[error("board is not valid HTML at line {line}: {why}")]
    BadHtml { line: u32, why: String },
    #[error("{what} is not allowed in a board")]
    Unsafe { what: String },
    #[error("{what} not found")]
    NotFound { what: String, valid: Vec<String> },
    #[error("{what} would be too large (max {max} bytes)")]
    TooLarge { what: String, max: u64 },
    #[error("{field}: {why}")]
    Invalid { field: String, why: String },
    #[error(transparent)]
    Path(#[from] PathError),
    #[error("{path}: {source}")]
    Io {
        path: PathBuf,
        source: std::io::Error,
    },
}

pub fn content_hash(bytes: &[u8]) -> String {
    let digest = Sha256::digest(bytes);
    digest.iter().map(|byte| format!("{byte:02x}")).collect()
}
