//! Image attachments: accepted types, limits and what each engine does with them.

use std::path::Path;

use crate::engine::EngineKind;

/// Largest single image, in bytes.
pub const MAX_IMAGE_BYTES: u64 = 10 * 1024 * 1024;
/// Most attachments one message carries.
pub const MAX_ATTACHMENTS: usize = 8;
/// File extensions accepted as images, lower case.
pub const IMAGE_EXTENSIONS: [&str; 5] = ["png", "jpg", "jpeg", "gif", "webp"];

/// How an engine receives an image.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ImageSupport {
    /// The CLI has an image flag; Forge passes the stored file with it.
    Flag,
    /// The CLI reads files by path; Forge names the stored file in the prompt.
    ByPath,
    /// The engine cannot take images; the text is sent without them.
    None,
}

pub fn image_support(engine: EngineKind) -> ImageSupport {
    match engine {
        EngineKind::Codex => ImageSupport::Flag,
        EngineKind::Claude => ImageSupport::ByPath,
        EngineKind::CursorAgent
        | EngineKind::Opencode
        | EngineKind::AnthropicApi
        | EngineKind::OpenAiApi
        | EngineKind::Ollama
        | EngineKind::Acp => ImageSupport::None,
    }
}

pub fn is_image_path(path: &Path) -> bool {
    path.extension()
        .and_then(|ext| ext.to_str())
        .is_some_and(|ext| {
            IMAGE_EXTENSIONS
                .iter()
                .any(|accepted| accepted.eq_ignore_ascii_case(ext))
        })
}

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum AttachError {
    #[error("{name} is {size_mb} MB; the limit is {max_mb} MB per image. Use a smaller image.")]
    TooLarge {
        name: String,
        size_mb: u64,
        max_mb: u64,
    },
    #[error(
        "A message takes at most {max} attachments. Remove one before adding another, or send in two messages."
    )]
    TooMany { max: usize },
    #[error("{name} is not a supported image. Attach a png, jpg, jpeg, gif or webp file.")]
    Unsupported { name: String },
    #[error("{name} is empty. Attach a different image.")]
    Empty { name: String },
    #[error("{name} could not be read: {reason}. Check that the file still exists and try again.")]
    Unreadable { name: String, reason: String },
}

impl AttachError {
    pub fn too_large(name: &str, bytes: u64) -> Self {
        AttachError::TooLarge {
            name: name.to_owned(),
            size_mb: bytes.div_ceil(1024 * 1024),
            max_mb: MAX_IMAGE_BYTES / (1024 * 1024),
        }
    }
}

pub fn check_image(name: &str, bytes: u64) -> Result<(), AttachError> {
    if !is_image_path(Path::new(name)) {
        return Err(AttachError::Unsupported {
            name: name.to_owned(),
        });
    }
    check_image_size(name, bytes)
}

/// Check the size alone, for images whose type is already known (pasted PNG).
pub fn check_image_size(name: &str, bytes: u64) -> Result<(), AttachError> {
    if bytes == 0 {
        return Err(AttachError::Empty {
            name: name.to_owned(),
        });
    }
    if bytes > MAX_IMAGE_BYTES {
        return Err(AttachError::too_large(name, bytes));
    }
    Ok(())
}

pub fn check_count(existing: usize) -> Result<(), AttachError> {
    if existing >= MAX_ATTACHMENTS {
        return Err(AttachError::TooMany {
            max: MAX_ATTACHMENTS,
        });
    }
    Ok(())
}

/// The text of a message that carries attachments and no words of its own.
pub const IMAGE_ONLY_PROMPT: &str = "See the attached image.";

/// The prompt to send for a draft: its trimmed text, or [`IMAGE_ONLY_PROMPT`] when the text is
/// empty and at least one attachment is present. `None` when there is nothing to send.
pub fn prompt_for_send(text: &str, attachments: usize) -> Option<String> {
    let text = text.trim();
    if !text.is_empty() {
        Some(text.to_owned())
    } else if attachments > 0 {
        Some(IMAGE_ONLY_PROMPT.to_owned())
    } else {
        None
    }
}

/// The composer's warning when images are attached for an engine that cannot take them.
pub fn unsupported_notice(engine_label: &str) -> String {
    format!(
        "{engine_label} cannot take images. The text is sent without them; switch engine to send the images."
    )
}
