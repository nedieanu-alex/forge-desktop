use std::collections::BTreeMap;

use serde_json::{Map, Value};

use crate::theme::{appearance_of, text_of};
use crate::{Appearance, MAX_ICON_ENTRIES, MAX_PATH_LEN, MAX_THEME_BYTES, ThemeError};

#[derive(Clone, Debug, PartialEq)]
pub struct IconTheme {
    pub name: String,
    pub appearance: Appearance,
    pub files: BTreeMap<String, String>,
    pub stems: BTreeMap<String, String>,
    pub suffixes: BTreeMap<String, String>,
    pub folder: Option<String>,
    pub folder_open: Option<String>,
}

fn safe_path(raw: &str) -> Result<String, ThemeError> {
    let refuse = || ThemeError::PathEscapes(raw.chars().take(80).collect());
    let trimmed = raw.strip_prefix("./").unwrap_or(raw);
    if trimmed.is_empty() || trimmed.len() > MAX_PATH_LEN {
        return Err(refuse());
    }
    if trimmed.contains(['\\', ':', '\0']) || trimmed.starts_with('/') {
        return Err(refuse());
    }
    if trimmed
        .split('/')
        .any(|part| part.is_empty() || part == "." || part == "..")
    {
        return Err(refuse());
    }
    if !trimmed.to_ascii_lowercase().ends_with(".svg") {
        return Err(refuse());
    }
    Ok(trimmed.to_string())
}

fn string_map(obj: &Map<String, Value>, key: &str, count: &mut usize) -> BTreeMap<String, String> {
    let mut out = BTreeMap::new();
    for (k, v) in obj
        .get(key)
        .and_then(Value::as_object)
        .into_iter()
        .flatten()
    {
        *count += 1;
        if let Some(text) = v.as_str() {
            out.insert(k.clone(), text.chars().take(200).collect());
        }
    }
    out
}

fn too_many(count: usize) -> Result<(), ThemeError> {
    if count > MAX_ICON_ENTRIES {
        return Err(ThemeError::TooManyIcons {
            count,
            max: MAX_ICON_ENTRIES,
        });
    }
    Ok(())
}

pub fn parse_icon_theme(bytes: &[u8]) -> Result<IconTheme, ThemeError> {
    if bytes.len() > MAX_THEME_BYTES {
        return Err(ThemeError::TooLarge {
            size: bytes.len(),
            max: MAX_THEME_BYTES,
        });
    }
    let root: Value = serde_json::from_slice(bytes).map_err(|e| ThemeError::Json(e.to_string()))?;
    let theme = root
        .get("themes")
        .and_then(Value::as_array)
        .ok_or(ThemeError::NotAFamily)?
        .first()
        .ok_or(ThemeError::NoThemes)?
        .as_object()
        .ok_or(ThemeError::NotAFamily)?;
    let name = text_of(theme, "name").ok_or(ThemeError::NotAFamily)?;
    let mut count = 0;
    let stems = string_map(theme, "file_stems", &mut count);
    let suffixes = string_map(theme, "file_suffixes", &mut count);
    too_many(count)?;
    let mut files = BTreeMap::new();
    let icons = theme
        .get("file_icons")
        .and_then(Value::as_object)
        .into_iter()
        .flatten();
    for (key, entry) in icons {
        count += 1;
        too_many(count)?;
        if let Some(path) = entry.get("path").and_then(Value::as_str) {
            files.insert(key.clone(), safe_path(path)?);
        }
    }
    let dirs = theme.get("directory_icons").and_then(Value::as_object);
    let dir_path = |key: &str| match dirs.and_then(|d| d.get(key)).and_then(Value::as_str) {
        Some(path) => safe_path(path).map(Some),
        None => Ok(None),
    };
    Ok(IconTheme {
        name,
        appearance: appearance_of(theme),
        files,
        stems,
        suffixes,
        folder: dir_path("collapsed")?,
        folder_open: dir_path("expanded")?,
    })
}
