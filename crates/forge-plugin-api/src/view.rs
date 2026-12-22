use crate::types::{Block, PanelView};

pub const MAX_BLOCKS: usize = 64;
pub const MAX_ROWS: usize = 500;
pub const MAX_STRING_BYTES: usize = 2048;
pub const MAX_VIEW_BYTES: usize = 1024 * 1024;

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum ViewError {
    #[error("the panel has more than {max} {what}; send fewer")]
    TooMany { what: &'static str, max: usize },
    #[error("the panel is larger than {max_bytes} bytes; send less")]
    TooLarge { max_bytes: usize },
    #[error("a panel text is longer than {max} bytes; shorten it")]
    StringTooLong { max: usize },
    #[error("{kind} blocks need a newer Forge")]
    NeedsNewerForge { kind: String },
}

pub fn check_view(view: &PanelView) -> Result<(), ViewError> {
    if view.blocks.len() > MAX_BLOCKS {
        return Err(ViewError::TooMany {
            what: "blocks",
            max: MAX_BLOCKS,
        });
    }
    if let Some(title) = &view.title {
        check_string(title)?;
    }
    for block in &view.blocks {
        check_block(block)?;
    }
    let bytes = serde_json::to_vec(view)
        .map(|v| v.len())
        .unwrap_or(usize::MAX);
    if bytes > MAX_VIEW_BYTES {
        return Err(ViewError::TooLarge {
            max_bytes: MAX_VIEW_BYTES,
        });
    }
    Ok(())
}

fn check_string(text: &str) -> Result<(), ViewError> {
    if text.len() > MAX_STRING_BYTES {
        return Err(ViewError::StringTooLong {
            max: MAX_STRING_BYTES,
        });
    }
    Ok(())
}

fn check_rows(what: &'static str, count: usize) -> Result<(), ViewError> {
    if count > MAX_ROWS {
        return Err(ViewError::TooMany {
            what,
            max: MAX_ROWS,
        });
    }
    Ok(())
}

fn check_block(block: &Block) -> Result<(), ViewError> {
    match block {
        Block::Metrics { items } => {
            check_rows("metrics", items.len())?;
            for item in items {
                check_string(&item.label)?;
                item.value.as_deref().map_or(Ok(()), check_string)?;
            }
            Ok(())
        }
        Block::Table { columns, rows } => {
            check_rows("table rows", rows.len())?;
            check_rows("table columns", columns.len())?;
            columns
                .iter()
                .chain(rows.iter().flatten())
                .try_for_each(|cell| check_string(cell))
        }
        Block::List { items } => {
            check_rows("list items", items.len())?;
            for item in items {
                check_string(&item.text)?;
                item.id.as_deref().map_or(Ok(()), check_string)?;
                item.detail.as_deref().map_or(Ok(()), check_string)?;
            }
            Ok(())
        }
        Block::Actions { actions } => {
            check_rows("buttons", actions.len())?;
            for button in actions {
                check_string(&button.action)?;
                check_string(&button.label)?;
                button.item.as_deref().map_or(Ok(()), check_string)?;
            }
            Ok(())
        }
        Block::Status { text, .. } | Block::Text { text } => check_string(text),
        Block::Form { .. } => Err(ViewError::NeedsNewerForge {
            kind: "form".to_owned(),
        }),
        Block::WebPage { .. } => Err(ViewError::NeedsNewerForge {
            kind: "web page".to_owned(),
        }),
        Block::Unknown => Err(ViewError::NeedsNewerForge {
            kind: "this kind of".to_owned(),
        }),
    }
}
