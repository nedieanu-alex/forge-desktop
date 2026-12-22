use crate::types::{MAX_MANIFEST_BYTES, Manifest};

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum ManifestError {
    #[error("the manifest is larger than {max} bytes; remove what the plugin does not need")]
    TooLarge { max: usize },
    #[error("the manifest is not UTF-8; save forge-plugin.toml as UTF-8")]
    NotUtf8,
    #[error("the manifest is not valid TOML: {0}")]
    Toml(String),
    #[error("`{field}`: {rule}")]
    Field { field: String, rule: String },
}

impl ManifestError {
    pub fn field(field: impl Into<String>, rule: impl Into<String>) -> Self {
        Self::Field {
            field: field.into(),
            rule: rule.into(),
        }
    }
}

pub fn parse_manifest(bytes: &[u8]) -> Result<(Manifest, toml::Table), ManifestError> {
    if bytes.len() > MAX_MANIFEST_BYTES {
        return Err(ManifestError::TooLarge {
            max: MAX_MANIFEST_BYTES,
        });
    }
    let text = std::str::from_utf8(bytes).map_err(|_| ManifestError::NotUtf8)?;
    let text = text.strip_prefix('\u{feff}').unwrap_or(text);
    let table: toml::Table = text
        .parse()
        .map_err(|e: toml::de::Error| ManifestError::Toml(e.message().to_owned()))?;
    for (key, value) in &table {
        refuse_floats_and_datetimes(key, value)?;
    }
    let manifest: Manifest = table
        .clone()
        .try_into()
        .map_err(|e: toml::de::Error| ManifestError::Toml(e.message().to_owned()))?;
    Ok((manifest, table))
}

fn refuse_floats_and_datetimes(path: &str, value: &toml::Value) -> Result<(), ManifestError> {
    match value {
        toml::Value::Float(_) => Err(ManifestError::field(
            path,
            "floats are not allowed; use a whole number or a string",
        )),
        toml::Value::Datetime(_) => Err(ManifestError::field(
            path,
            "dates and times are not allowed; use a string",
        )),
        toml::Value::Table(table) => table.iter().try_for_each(|(key, inner)| {
            refuse_floats_and_datetimes(&format!("{path}.{key}"), inner)
        }),
        toml::Value::Array(items) => items.iter().enumerate().try_for_each(|(index, inner)| {
            refuse_floats_and_datetimes(&format!("{path}[{index}]"), inner)
        }),
        toml::Value::String(_) | toml::Value::Integer(_) | toml::Value::Boolean(_) => Ok(()),
    }
}
